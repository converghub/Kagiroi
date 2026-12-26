use crate::cap::res_table::{
    ClaimError, RES_TABLE, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
    ResCommittedReleaseGuard, ResDependencyPinV1, ResGenerationGuard,
};
use crate::cap::resid::ResId;
use crate::cap::{Capability, Rights, make_mac};
use crate::iommu::backend::{
    IommuActivationHealthV2, IommuCommandEffectV2, IommuCommandIdentityV2, IommuCommandResultV2,
};
use crate::iommu::state::{IommuDomainIdentityV2, IommuMappingIdentityV2};
use crate::sync::Mutex;
use abi::iommu::IommuError;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::mem;
use core::num::NonZeroU64;
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(any(test, target_arch = "aarch64"))]
use super::authority::DmaBindingCustodyV2;
#[cfg(any(test, target_arch = "aarch64"))]
use super::authority::DmaBoundUnmapCommandV2;
#[cfg(not(any(test, target_arch = "aarch64")))]
enum DmaBoundUnmapCommandV2 {}
/// This adapter has no binding issuer. An uninhabited type prevents a scalar,
/// transport-ready flag or compatibility constructor from manufacturing one.
#[cfg(not(any(test, target_arch = "aarch64")))]
#[derive(Debug, PartialEq, Eq)]
enum DmaBindingCustodyV2 {}
#[cfg(not(any(test, target_arch = "aarch64")))]
impl DmaBindingCustodyV2 {
    fn domain(&self) -> IommuDomainIdentityV2 {
        match *self {}
    }
    fn refers_to(&self, _cap: Capability, _incarnation: u64) -> bool {
        match *self {}
    }
    fn prepare_unmap_command(
        &self,
        _mapping: IommuMappingIdentityV2,
    ) -> Result<DmaBoundUnmapCommandV2, IommuError> {
        match *self {}
    }
}

struct RegistrationBindingCaptureV2 {
    binding: DmaBindingCustodyV2,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
}

fn capture_registration_binding(
    pid: u32,
    binding: Capability,
    inputs: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<RegistrationBindingCaptureV2, DmaError> {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    {
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(DmaError::InvalidPageCapability)?;
        let address_pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                identity,
            )
            .ok_or(DmaError::InvalidPageCapability)?;
        let binding = super::authority::capture_dma_binding_v2(pid, binding, inputs, &address_pin)
            .map_err(|_| DmaError::InvalidPageCapability)?;
        Ok(RegistrationBindingCaptureV2 {
            binding,
            address_pin,
        })
    }
    #[cfg(test)]
    {
        super::authority::capture_dma_binding_v2(pid, binding, inputs)
            .map(|binding| RegistrationBindingCaptureV2 { binding })
            .map_err(|_| DmaError::InvalidPageCapability)
    }
    #[cfg(not(any(test, target_arch = "aarch64")))]
    {
        let _ = (pid, binding, inputs);
        Err(DmaError::InvalidPageCapability)
    }
}

pub const DMA_RESOURCE_TYPE: u8 = abi::capability::DMA_REGION_RESOURCE_TYPE_V1;
const DMA_TABLE_SIZE: usize = 256;
// Bound one caller's copied input and pin scratch independently of the global
// identity inventory shared by every address space.
pub(crate) const MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1: usize =
    abi::iommu_control::MAX_DMA_REGISTRATION_PAGES_V2;
const _: () = assert!(MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 <= RES_TABLE_SIZE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DmaIdentityV1 {
    res: ResId,
    owner: u32,
    base_pfn: u64,
    page_count: u64,
}

type DmaPageDependencyPinV1 = ResDependencyPinV1<'static, RES_TABLE_SIZE>;
// The table and the map-outcome quarantine both own these pins until an
// exact unmap. Shared files retain allocator identity without minting page caps.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) trait SharedDmaBacking: Send + Sync {
    /// Return a physically contiguous prefix of resident allocations held by self.
    fn read_prefix(&self, offset: u64, bytes: u64) -> Option<(u64, u64, u64, u64)>;
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct SharedReadRun {
    pub(super) base_pfn: u64,
    pub(super) pages: u64,
    iova: u64,
    bytes: u64,
    _owner: alloc::sync::Arc<dyn SharedDmaBacking>,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl SharedReadRun {
    pub(crate) fn retain(
        owner: alloc::sync::Arc<dyn SharedDmaBacking>,
        offset: u64,
        requested: u64,
    ) -> Option<Self> {
        let (base_pfn, pages, iova, bytes) = owner.read_prefix(offset, requested)?;
        let base = base_pfn.checked_mul(4096)?;
        if pages == 0
            || pages > MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 as u64
            || iova.checked_sub(base)? >= 4096
            || bytes == 0
            || bytes > requested
            || iova.checked_add(bytes)? > base.checked_add(pages.checked_mul(4096)?)?
        {
            return None;
        }
        Some(Self {
            base_pfn,
            pages,
            iova,
            bytes,
            _owner: owner,
        })
    }
}

enum DmaBackingPin {
    Owned(#[allow(dead_code)] DmaPageDependencyPinV1),
    #[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active, not(test)))]
    Shared(#[allow(dead_code)] SharedReadRun),
}

type DmaResDependencyPinV1 = ResDependencyPinV1<'static, RES_TABLE_SIZE>;

/// Sole transition owner for one DMA mapping lifecycle.  Backend requests and
/// journals receive only its Copy correlation identity; this non-Copy value
/// remains in exactly one registration/active/quarantine slot until teardown.
#[derive(Debug, PartialEq, Eq)]
struct IommuMappingAuthorityV2 {
    identity: IommuMappingIdentityV2,
    binding: Option<DmaBindingCustodyV2>,
}

impl IommuMappingAuthorityV2 {
    fn new(
        domain: IommuDomainIdentityV2,
        mapping_generation: NonZeroU64,
        iova: u64,
        pfn: u64,
        page_count: u64,
        perm: abi::iommu::IommuPerm,
    ) -> Self {
        Self {
            identity: IommuMappingIdentityV2::new(
                domain,
                mapping_generation,
                iova,
                pfn,
                page_count,
                perm,
            ),
            binding: None,
        }
    }

    fn identity(&self) -> IommuMappingIdentityV2 {
        self.identity
    }

    fn submit_map(&self) -> IommuCommandResultV2 {
        let Some(binding) = self.binding.as_ref() else {
            return IommuCommandResultV2::rejected_before_request(IommuError::NoBinding);
        };
        #[cfg(any(test, target_arch = "aarch64"))]
        {
            super::authority::dma_map_v2(binding, self.identity)
        }
        #[cfg(not(any(test, target_arch = "aarch64")))]
        {
            match *binding {}
        }
    }

    fn prepare_unmap_command(&self) -> Result<Option<DmaBoundUnmapCommandV2>, IommuError> {
        match self.binding.as_ref() {
            Some(binding) => binding.prepare_unmap_command(self.identity).map(Some),
            #[cfg(test)]
            None => Ok(None), // Existing RAM-only lifecycle fixtures; no production issuer.
            #[cfg(not(test))]
            None => Err(IommuError::NoBinding),
        }
    }
}

struct DmaActiveV1 {
    identity: DmaIdentityV1,
    mapping: Option<IommuMappingAuthorityV2>,
    #[allow(
        dead_code,
        reason = "the field's value is linear backing-page custody whose Drop, not scalar inspection, releases the pins"
    )]
    page_pins: Vec<DmaBackingPin>,
}

struct DmaMapOutcomeUnknownV1 {
    identity: DmaIdentityV1,
    mapping: IommuMappingAuthorityV2,
    error: IommuError,
    command_identity: IommuCommandIdentityV2,
    #[allow(
        dead_code,
        reason = "map-outcome quarantine owns backing-page reuse exclusion until exact reconciliation"
    )]
    page_pins: Vec<DmaBackingPin>,
    dma_res_pin: DmaResDependencyPinV1,
}

#[allow(
    dead_code,
    reason = "quarantine retains the exact backend failure as structured recovery provenance even before a diagnostic projection is connected"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DmaQuarantineReasonV1 {
    DestroyUnmap(IommuCommandResultV2),
}

enum DmaSlotV1 {
    Reserved(DmaIdentityV1),
    Active(DmaActiveV1),
    Sealed(DmaActiveV1),
    MapOutcomeUnknown(DmaMapOutcomeUnknownV1),
    Quarantined {
        active: DmaActiveV1,
        reason: DmaQuarantineReasonV1,
    },
}

impl DmaSlotV1 {
    fn identity(&self) -> DmaIdentityV1 {
        match self {
            Self::Reserved(identity) => *identity,
            Self::Active(active) | Self::Sealed(active) => active.identity,
            Self::MapOutcomeUnknown(quarantine) => quarantine.identity,
            Self::Quarantined { active, .. } => active.identity,
        }
    }

    fn active_identity(&self) -> Option<DmaIdentityV1> {
        match self {
            Self::Active(active) => Some(active.identity),
            Self::Reserved(_)
            | Self::Sealed(_)
            | Self::MapOutcomeUnknown(_)
            | Self::Quarantined { .. } => None,
        }
    }

    fn registered_identity(&self) -> Option<DmaIdentityV1> {
        match self {
            Self::Active(active) | Self::Sealed(active) => Some(active.identity),
            Self::MapOutcomeUnknown(quarantine) => Some(quarantine.identity),
            Self::Quarantined { active, .. } => Some(active.identity),
            Self::Reserved(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DmaSealedSnapshotV1 {
    identity: DmaIdentityV1,
    mapping: Option<IommuMappingIdentityV2>,
}

struct DmaTable {
    slots: [Option<DmaSlotV1>; DMA_TABLE_SIZE],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DmaTableInsertErrorV1 {
    InvalidRange,
    Overlap,
    TableFull,
}

impl DmaTable {
    fn prepare_sealed_unmap_command(
        &self,
        sealed: DmaSealedSnapshotV1,
    ) -> Result<Option<DmaBoundUnmapCommandV2>, IommuError> {
        let active = self
            .slots
            .iter()
            .flatten()
            .find_map(|slot| match slot {
                DmaSlotV1::Sealed(active)
                    if active.identity == sealed.identity
                        && active
                            .mapping
                            .as_ref()
                            .map(IommuMappingAuthorityV2::identity)
                            == sealed.mapping =>
                {
                    Some(active)
                }
                _ => None,
            })
            .ok_or(IommuError::NoBinding)?;
        match active.mapping.as_ref() {
            Some(mapping) => mapping.prepare_unmap_command(),
            None => Ok(None),
        }
    }

    const fn new() -> Self {
        Self {
            slots: [const { None }; DMA_TABLE_SIZE],
        }
    }

    fn insert_reserved(&mut self, identity: DmaIdentityV1) -> Result<(), DmaTableInsertErrorV1> {
        let candidate = checked_pfn_range(identity).ok_or(DmaTableInsertErrorV1::InvalidRange)?;
        if self.slots.iter().flatten().any(|slot| {
            let Some(existing) = checked_pfn_range(slot.identity()) else {
                dma_registration_fail_stop();
            };
            half_open_ranges_overlap(candidate, existing)
        }) {
            return Err(DmaTableInsertErrorV1::Overlap);
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) else {
            return Err(DmaTableInsertErrorV1::TableFull);
        };
        *slot = Some(DmaSlotV1::Reserved(identity));
        Ok(())
    }

    fn activate_reserved_exact(
        &mut self,
        expected: DmaIdentityV1,
        mapping: Option<IommuMappingAuthorityV2>,
        page_pins: Vec<DmaBackingPin>,
    ) -> Result<(), ()> {
        let Some(slot) = self.slots.iter_mut().find(
            |slot| matches!(slot, Some(DmaSlotV1::Reserved(identity)) if *identity == expected),
        ) else {
            return Err(());
        };
        *slot = Some(DmaSlotV1::Active(DmaActiveV1 {
            identity: expected,
            mapping,
            page_pins,
        }));
        Ok(())
    }

    fn rollback_reserved_exact(&mut self, expected: DmaIdentityV1) -> Result<(), ()> {
        let Some(slot) = self.slots.iter_mut().find(
            |slot| matches!(slot, Some(DmaSlotV1::Reserved(identity)) if *identity == expected),
        ) else {
            return Err(());
        };
        *slot = None;
        Ok(())
    }

    fn quarantine_reserved_map_outcome_unknown_exact(
        &mut self,
        expected: DmaIdentityV1,
        mapping: IommuMappingAuthorityV2,
        error: IommuError,
        command_identity: IommuCommandIdentityV2,
        page_pins: Vec<DmaBackingPin>,
        dma_res_pin: DmaResDependencyPinV1,
    ) -> Result<(), ()> {
        let Some(slot) = self.slots.iter_mut().find(
            |slot| matches!(slot, Some(DmaSlotV1::Reserved(identity)) if *identity == expected),
        ) else {
            return Err(());
        };
        *slot = Some(DmaSlotV1::MapOutcomeUnknown(DmaMapOutcomeUnknownV1 {
            identity: expected,
            mapping,
            error,
            command_identity,
            page_pins,
            dma_res_pin,
        }));
        Ok(())
    }

    fn seal_exact(&mut self, res: ResId, owner: u32) -> Result<DmaSealedSnapshotV1, ()> {
        let Some(slot) = self.slots.iter_mut().find(|slot| {
            matches!(
                slot,
                Some(DmaSlotV1::Active(active))
                    | Some(DmaSlotV1::Quarantined { active, .. })
                    if active.identity.res == res && active.identity.owner == owner
            )
        }) else {
            return Err(());
        };
        let active = match slot.take().unwrap_or_else(|| dma_registration_fail_stop()) {
            DmaSlotV1::Active(active) | DmaSlotV1::Quarantined { active, .. } => active,
            DmaSlotV1::Reserved(_) | DmaSlotV1::Sealed(_) | DmaSlotV1::MapOutcomeUnknown(_) => {
                dma_registration_fail_stop()
            }
        };
        let snapshot = DmaSealedSnapshotV1 {
            identity: active.identity,
            mapping: active
                .mapping
                .as_ref()
                .map(IommuMappingAuthorityV2::identity),
        };
        *slot = Some(DmaSlotV1::Sealed(active));
        Ok(snapshot)
    }

    fn finish_sealed_exact(&mut self, expected: DmaSealedSnapshotV1) -> Result<DmaActiveV1, ()> {
        let Some(slot) = self.slots.iter_mut().find(|slot| {
            matches!(
                slot,
                Some(DmaSlotV1::Sealed(active))
                    if active.identity == expected.identity
                        && active.mapping.as_ref().map(IommuMappingAuthorityV2::identity)
                            == expected.mapping
            )
        }) else {
            return Err(());
        };
        match slot.take().unwrap_or_else(|| dma_registration_fail_stop()) {
            DmaSlotV1::Sealed(active) => Ok(active),
            DmaSlotV1::Reserved(_)
            | DmaSlotV1::Active(_)
            | DmaSlotV1::MapOutcomeUnknown(_)
            | DmaSlotV1::Quarantined { .. } => dma_registration_fail_stop(),
        }
    }

    fn quarantine_sealed_exact(
        &mut self,
        expected: DmaSealedSnapshotV1,
        reason: DmaQuarantineReasonV1,
    ) -> Result<(), ()> {
        let Some(slot) = self.slots.iter_mut().find(|slot| {
            matches!(
                slot,
                Some(DmaSlotV1::Sealed(active))
                    if active.identity == expected.identity
                        && active.mapping.as_ref().map(IommuMappingAuthorityV2::identity)
                            == expected.mapping
            )
        }) else {
            return Err(());
        };
        let active = match slot.take().unwrap_or_else(|| dma_registration_fail_stop()) {
            DmaSlotV1::Sealed(active) => active,
            DmaSlotV1::Reserved(_)
            | DmaSlotV1::Active(_)
            | DmaSlotV1::MapOutcomeUnknown(_)
            | DmaSlotV1::Quarantined { .. } => dma_registration_fail_stop(),
        };
        *slot = Some(DmaSlotV1::Quarantined { active, reason });
        Ok(())
    }

    #[cfg(test)]
    fn take_map_outcome_unknown_exact(
        &mut self,
        expected_identity: DmaIdentityV1,
        expected_mapping: IommuMappingIdentityV2,
    ) -> Result<(usize, DmaMapOutcomeUnknownV1), DmaMapOutcomeReconcileErrorV1> {
        let Some(index) = self.slots.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|slot| slot.identity() == expected_identity)
        }) else {
            return Err(DmaMapOutcomeReconcileErrorV1::NotFound);
        };
        let Some(DmaSlotV1::MapOutcomeUnknown(quarantine)) = self.slots[index].as_ref() else {
            return Err(DmaMapOutcomeReconcileErrorV1::NotFound);
        };
        if quarantine.mapping.identity() != expected_mapping {
            return Err(DmaMapOutcomeReconcileErrorV1::WrongOperation);
        }
        match self.slots[index]
            .take()
            .unwrap_or_else(|| dma_registration_fail_stop())
        {
            DmaSlotV1::MapOutcomeUnknown(quarantine) => Ok((index, quarantine)),
            DmaSlotV1::Reserved(_)
            | DmaSlotV1::Active(_)
            | DmaSlotV1::Sealed(_)
            | DmaSlotV1::Quarantined { .. } => dma_registration_fail_stop(),
        }
    }

    #[cfg(test)]
    fn restore_map_outcome_unknown_exact(
        &mut self,
        index: usize,
        quarantine: DmaMapOutcomeUnknownV1,
    ) {
        if self.slots.get(index).is_none() || self.slots[index].is_some() {
            dma_registration_fail_stop();
        }
        self.slots[index] = Some(DmaSlotV1::MapOutcomeUnknown(quarantine));
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DmaMapOutcomeReconcileErrorV1 {
    NotFound,
    WrongOperation,
    CleanupBlocked,
}

fn checked_pfn_range(identity: DmaIdentityV1) -> Option<(u64, u64)> {
    (identity.page_count != 0)
        .then_some(identity.base_pfn)
        .and_then(|start| {
            start
                .checked_add(identity.page_count)
                .map(|end| (start, end))
        })
        .filter(|(_, end)| *end <= abi::iommu::DMA_PFN_EXCLUSIVE_END_V1)
}

fn half_open_ranges_overlap(left: (u64, u64), right: (u64, u64)) -> bool {
    left.0 < right.1 && right.0 < left.1
}

static DMA_TABLE: Mutex<DmaTable> = Mutex::new(DmaTable::new());

#[cfg(target_arch = "aarch64")]
pub(crate) fn is_shared_read_mapping(res: ResId, owner: u32, incarnation: u64) -> bool {
    DMA_TABLE.lock().slots.iter().flatten().any(|slot| {
        let DmaSlotV1::Active(active) = slot else {
            return false;
        };
        active.identity.res == res
            && active.identity.owner == owner
            && active.mapping.as_ref().is_some_and(|m| {
                m.identity.mapping_generation().get() == incarnation && m.identity.is_shared_read()
            })
    })
}
static NEXT_DMA_ID: AtomicU32 = AtomicU32::new(1);

/// Test-only model of the still-missing hardware-specific exact reconcile
/// receipt. Production deliberately has no constructor or cleanup entrypoint:
/// until V2 can prove the submitted mapping absent in the same backend
/// incarnation, map-outcome quarantine is permanent.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DmaMapAbsentReceiptForTestV1 {
    identity: DmaIdentityV1,
    mapping: IommuMappingIdentityV2,
    command_identity: IommuCommandIdentityV2,
}

#[cfg(test)]
fn reconcile_map_outcome_unknown_for_test(
    receipt: DmaMapAbsentReceiptForTestV1,
) -> Result<(), DmaMapOutcomeReconcileErrorV1> {
    let (slot_index, mut quarantine) = DMA_TABLE
        .lock()
        .take_map_outcome_unknown_exact(receipt.identity, receipt.mapping)?;
    if quarantine.command_identity != receipt.command_identity {
        DMA_TABLE
            .lock()
            .restore_map_outcome_unknown_exact(slot_index, quarantine);
        return Err(DmaMapOutcomeReconcileErrorV1::WrongOperation);
    }
    if quarantine
        .dma_res_pin
        .release_owned_resource_exact(quarantine.identity.res, quarantine.identity.owner)
        .is_err()
    {
        DMA_TABLE
            .lock()
            .restore_map_outcome_unknown_exact(slot_index, quarantine);
        return Err(DmaMapOutcomeReconcileErrorV1::CleanupBlocked);
    }
    // The exact backend receipt has proven the possible mapping absent and
    // the dedicated DMA identity has been retired atomically with its pin.
    // Only now may backing-page dependencies be released.
    drop(quarantine.page_pins);
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct DmaRegionInfo {
    pub res: ResId,
    pub owner: u32,
    pub base_pfn: u64,
    pub page_count: u64,
}

impl From<DmaIdentityV1> for DmaRegionInfo {
    fn from(identity: DmaIdentityV1) -> Self {
        Self {
            res: identity.res,
            owner: identity.owner,
            base_pfn: identity.base_pfn,
            page_count: identity.page_count,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmaError {
    Invalid,
    Overflow,
    NotOwned,
    InvalidPageCapability,
    NonContiguous,
    Overlap,
    TableFull,
    ClaimFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestroyRegionError {
    NotFound,
    ReleaseFailed,
    Quarantined,
}

/// Effect-classified failure returned to the DMA registration syscall.
///
/// Callers may map the embedded hardware error to an errno, but must not erase
/// the distinction while they still own rollback/quarantine custody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DmaMappingCommitErrorV1 {
    RejectedNoRequestedEffect(IommuError),
    OutcomeUnknown(IommuError),
}

impl DmaMappingCommitErrorV1 {
    pub(crate) const fn syscall_errno(self) -> isize {
        use abi::errno::{EBUSY, EINVAL, EIO, ENOSYS, EPERM};
        match self {
            Self::OutcomeUnknown(_) => -EIO,
            Self::RejectedNoRequestedEffect(error) => match error {
                IommuError::DomainAuthorityMismatch
                | IommuError::NoBinding
                | IommuError::PermEscalation => -EPERM,
                IommuError::Misaligned | IommuError::PfnOutOfRange => -EINVAL,
                IommuError::HardwareEnforcementRequired | IommuError::EnforcementEpochExhausted => {
                    -ENOSYS
                }
                IommuError::Overlap
                | IommuError::JournalFull
                | IommuError::BackendUnavailable
                | IommuError::RequestDigestMismatch
                | IommuError::BackendIncarnationMismatch
                | IommuError::CommandSequenceMismatch
                | IommuError::TransportInvalidated
                | IommuError::Ok => -EBUSY,
            },
        }
    }
}

type DmaResClaimCustodyV1 = ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>;

/// Linear custody for DMA registration across exact pre-existing page-owner
/// pins, the dedicated DMA RES, one hidden DMA row, and at most one whole-range
/// IOMMU mapping.
///
/// A mapping never borrows or adopts pre-existing IOMMU state.  Once mapping
/// succeeds, its exact operation and exact backing-page RES dependencies stay
/// in the row until exact unmap succeeds.  Unmap failure is a typed quarantine,
/// never a warning-success release.
#[must_use = "DMA registration must be composed with exact Cap publication or rolled back"]
pub(crate) struct DmaRegistrationCustodyV1 {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    identity: DmaIdentityV1,
    capability: Capability,
    page_pins: Vec<DmaBackingPin>,
    dma_claim: Option<DmaResClaimCustodyV1>,
    mapping_generation: NonZeroU64,
    input_authority: Option<crate::cap::table::ExactCapabilityMutationAuthorityV1>,
    binding: Option<DmaBindingCustodyV2>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl DmaRegistrationCustodyV1 {
    pub(crate) fn capability(&self) -> Capability {
        self.capability
    }

    fn exact_mapping_authority(
        &mut self,
        domain: IommuDomainIdentityV2,
    ) -> Result<IommuMappingAuthorityV2, IommuError> {
        use abi::iommu::{IommuPerm, PAGE_SIZE};
        if self
            .binding
            .as_ref()
            .is_some_and(|binding| binding.domain() != domain)
        {
            return Err(IommuError::DomainAuthorityMismatch);
        }
        #[cfg(not(test))]
        if self.binding.is_none() {
            return Err(IommuError::NoBinding);
        }
        let mut authority = IommuMappingAuthorityV2::new(
            domain,
            self.mapping_generation,
            self.identity
                .base_pfn
                .checked_mul(PAGE_SIZE)
                .ok_or(IommuError::Misaligned)?,
            self.identity.base_pfn,
            self.identity.page_count,
            match self.page_pins.first() {
                #[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active, not(test)))]
                Some(DmaBackingPin::Shared(_)) => IommuPerm::R,
                _ => IommuPerm::R | IommuPerm::W | IommuPerm::DMA,
            },
        );
        #[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active, not(test)))]
        if let [DmaBackingPin::Shared(pin)] = self.page_pins.as_slice() {
            if !authority.identity.bind_shared_read(pin) {
                return Err(IommuError::PermEscalation);
            }
        }
        authority.binding = self.binding.take();
        Ok(authority)
    }

    /// Move the exact input CapTable guard into the output reservation. The
    /// same guard stays held until commit/drop; never take CAP_TABLES again.
    pub(crate) fn reserve_capability_publication(
        mut self,
    ) -> Result<DmaRegistrationPublicationCustodyV1, crate::cap::table::CapTableError> {
        let inputs = self
            .input_authority
            .take()
            .ok_or(crate::cap::table::CapTableError)?;
        let namespace = crate::namespace::binding_or_unbound(self.identity.owner).pid;
        let authority = self
            .dma_claim
            .as_ref()
            .and_then(|claim| {
                claim.newly_acquired_authority_exact(self.identity.res, self.identity.owner)
            })
            .unwrap_or_else(|| dma_registration_fail_stop());
        let (publication, exact_input_pins) = inputs.reserve_dma_output(
            self.identity.owner,
            self.capability,
            namespace,
            authority,
            #[cfg(any(test, target_arch = "aarch64"))]
            self.binding.as_ref(),
        )?;
        if publication.reserved_capability() != self.capability {
            dma_registration_fail_stop();
        }
        Ok(DmaRegistrationPublicationCustodyV1 {
            #[cfg(all(target_arch = "aarch64", not(test)))]
            address_pin: self.address_pin.take(),
            registration: Some(self),
            publication: Some(publication),
            _exact_input_pins: exact_input_pins,
            terminal: false,
            _not_send_sync: PhantomData,
        })
    }

    #[cfg(test)]
    pub(crate) fn compose_hidden_capability_reservation(
        self,
        publication: crate::cap::table::CapTableHiddenPublicationReservationV1,
    ) -> DmaRegistrationPublicationCustodyV1 {
        if publication.reserved_capability() != self.capability {
            dma_registration_fail_stop();
        }
        DmaRegistrationPublicationCustodyV1 {
            registration: Some(self),
            publication: Some(publication),
            _exact_input_pins: Vec::new(),
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }

    fn commit_after_exact_mapping(mut self, mapping: Option<IommuMappingAuthorityV2>) {
        if DMA_TABLE
            .lock()
            .activate_reserved_exact(self.identity, mapping, mem::take(&mut self.page_pins))
            .is_err()
        {
            dma_registration_fail_stop();
        }
        // Dedicated DMA authority becomes visible only after the exact page
        // dependencies and Active row are durable. CapSlot publication is the
        // caller's final step after this method returns.
        self.dma_claim
            .take()
            .unwrap_or_else(|| dma_registration_fail_stop())
            .complete_capability_publication();
        self.terminal = true;
    }

    fn quarantine_after_map_outcome_unknown(
        mut self,
        mapping: IommuMappingAuthorityV2,
        error: IommuError,
        command_identity: IommuCommandIdentityV2,
    ) {
        let dma_res_pin = self
            .dma_claim
            .take()
            .unwrap_or_else(|| dma_registration_fail_stop())
            .complete_publication_with_dependency_pin();
        if DMA_TABLE
            .lock()
            .quarantine_reserved_map_outcome_unknown_exact(
                self.identity,
                mapping,
                error,
                command_identity,
                mem::take(&mut self.page_pins),
                dma_res_pin,
            )
            .is_err()
        {
            dma_registration_fail_stop();
        }
        self.terminal = true;
    }

    #[cfg(test)]
    fn commit_without_capability_for_test(self, mapping: Option<IommuMappingAuthorityV2>) {
        self.commit_after_exact_mapping(mapping);
    }

    #[cfg(test)]
    fn attempt_exact_mapping_without_capability_for_test(
        mut self,
        map: impl FnOnce(&IommuMappingIdentityV2) -> IommuCommandResultV2,
    ) -> Result<(), DmaMappingCommitErrorV1> {
        let authority = self
            .exact_mapping_authority(IommuDomainIdentityV2::for_test(0xD1A6_1001, 1))
            .map_err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect)?;
        let identity = authority.identity();
        let result = map(&identity);
        match (result.effect, result.activation_health) {
            (IommuCommandEffectV2::Committed, IommuActivationHealthV2::Healthy) => {
                self.commit_after_exact_mapping(Some(authority));
                Ok(())
            }
            (IommuCommandEffectV2::RejectedNoRequestedEffect(error), _) => {
                Err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect(error))
            }
            (IommuCommandEffectV2::OutcomeUnknown(_), _)
            | (IommuCommandEffectV2::Committed, IommuActivationHealthV2::Invalidated(_)) => {
                let command_identity = result
                    .identity
                    .unwrap_or_else(|| dma_registration_fail_stop());
                let error = match result.effect {
                    IommuCommandEffectV2::OutcomeUnknown(error) => error,
                    IommuCommandEffectV2::Committed => IommuError::TransportInvalidated,
                    IommuCommandEffectV2::RejectedNoRequestedEffect(_) => {
                        dma_registration_fail_stop()
                    }
                };
                self.quarantine_after_map_outcome_unknown(authority, error, command_identity);
                Err(DmaMappingCommitErrorV1::OutcomeUnknown(error))
            }
        }
    }

    fn rollback_in_place(&mut self) {
        if self.terminal {
            return;
        }
        drop(self.input_authority.take());
        if DMA_TABLE
            .lock()
            .rollback_reserved_exact(self.identity)
            .is_err()
        {
            dma_registration_fail_stop();
        }
        self.dma_claim
            .take()
            .unwrap_or_else(|| dma_registration_fail_stop())
            .rollback_capability_publication();
        // Exact page owners predate this registration; rollback only releases
        // the dependency pins and never releases or remints page authority.
        drop(mem::take(&mut self.page_pins));
        self.terminal = true;
    }
}

impl Drop for DmaRegistrationCustodyV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

/// A hidden CapSlot reservation composed with the entire DMA registration
/// prefix. The reservation retains CAP_TABLES across the bounded exact IOMMU
/// command. Page count is bounded by `MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1`, and
/// hardware polling has an explicit finite spin budget. Lock order is
/// `CAP_TABLES -> IOMMU_RUNTIME -> DMA_TABLE`; the
/// unified runtime owns mode, backend, journal, and poison posture together.
/// The exact map is the last fallible step; success is followed only by
/// row/pin/RES/Cap publication moves.
#[must_use = "DMA registration publication must be committed or rolled back"]
pub(crate) struct DmaRegistrationPublicationCustodyV1 {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    registration: Option<DmaRegistrationCustodyV1>,
    publication: Option<crate::cap::table::CapTableHiddenPublicationReservationV1>,
    _exact_input_pins: Vec<DmaPageDependencyPinV1>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl DmaRegistrationPublicationCustodyV1 {
    pub(crate) fn commit_exact_mapping(mut self) -> Result<(), DmaMappingCommitErrorV1> {
        let domain = self
            .registration
            .as_ref()
            .and_then(|registration| registration.binding.as_ref())
            .map(DmaBindingCustodyV2::domain);
        #[cfg(all(target_arch = "aarch64", not(test)))]
        let mode = self
            .registration
            .as_ref()
            .and_then(|registration| registration.binding.as_ref())
            .map_or(
                crate::iommu::backend::IommuEnforcementModeV1::Disabled,
                crate::iommu::authority::binding_enforcement_mode_v2,
            );
        #[cfg(not(all(target_arch = "aarch64", not(test))))]
        let mode = crate::iommu::enforcement_mode();
        self.commit_exact_mapping_using(mode, domain, IommuMappingAuthorityV2::submit_map)
    }

    fn commit_exact_mapping_using(
        &mut self,
        enforcement_mode: crate::iommu::backend::IommuEnforcementModeV1,
        domain_identity: Option<IommuDomainIdentityV2>,
        map: impl FnOnce(&IommuMappingAuthorityV2) -> IommuCommandResultV2,
    ) -> Result<(), DmaMappingCommitErrorV1> {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if self
            .address_pin
            .as_ref()
            .is_none_or(|pin| !pin.revalidate())
        {
            return Err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect(
                IommuError::NoBinding,
            ));
        }
        // Global transport readiness is insufficient. Until a caller presents
        // an exact endpoint/domain binding capability, even a hypothetically
        // hardware-enforced backend remains mutation-zero.
        enforcement_mode
            .require_hardware_enforced()
            .map_err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect)?;
        let domain_identity = domain_identity.ok_or(
            DmaMappingCommitErrorV1::RejectedNoRequestedEffect(IommuError::NoBinding),
        )?;
        let authority = self
            .registration
            .as_mut()
            .unwrap_or_else(|| dma_registration_fail_stop())
            .exact_mapping_authority(domain_identity)
            .map_err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect)?;
        let identity = authority.identity();
        // This is intentionally the last fallible operation. The hidden Cap
        // reservation remains exclusive until the suffix completes.
        let result = strict_dma_map_using(enforcement_mode, &identity, |_| map(&authority));
        match (result.effect, result.activation_health) {
            (IommuCommandEffectV2::Committed, IommuActivationHealthV2::Healthy) => {
                #[cfg(all(target_arch = "aarch64", not(test)))]
                let published = self
                    .registration
                    .as_ref()
                    .map(|r| (r.identity.owner, r.capability))
                    .unwrap_or_else(|| dma_registration_fail_stop());
                self.registration
                    .take()
                    .unwrap_or_else(|| dma_registration_fail_stop())
                    .commit_after_exact_mapping(Some(authority));
                self.publication
                    .take()
                    .unwrap_or_else(|| dma_registration_fail_stop())
                    .commit_infallible();
                #[cfg(all(target_arch = "aarch64", not(test)))]
                if !identity.is_shared_read() {
                    super::authority::normal_dma_published(identity, published.0, published.1);
                }
                self.terminal = true;
                Ok(())
            }
            (IommuCommandEffectV2::RejectedNoRequestedEffect(error), _) => {
                Err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect(error))
            }
            (IommuCommandEffectV2::OutcomeUnknown(_), _)
            | (IommuCommandEffectV2::Committed, IommuActivationHealthV2::Invalidated(_)) => {
                // Release the unchanged hidden CapSlot reservation first. The
                // exact DMA RES and backing-page dependencies then move into a
                // typed quarantine row; no token becomes observable.
                drop(
                    self.publication
                        .take()
                        .unwrap_or_else(|| dma_registration_fail_stop()),
                );
                self.registration
                    .take()
                    .unwrap_or_else(|| dma_registration_fail_stop())
                    .quarantine_after_map_outcome_unknown(
                        authority,
                        match result.effect {
                            IommuCommandEffectV2::OutcomeUnknown(error) => error,
                            IommuCommandEffectV2::Committed => IommuError::TransportInvalidated,
                            IommuCommandEffectV2::RejectedNoRequestedEffect(_) => {
                                dma_registration_fail_stop()
                            }
                        },
                        result
                            .identity
                            .unwrap_or_else(|| dma_registration_fail_stop()),
                    );
                self.terminal = true;
                Err(DmaMappingCommitErrorV1::OutcomeUnknown(
                    match result.effect {
                        IommuCommandEffectV2::OutcomeUnknown(error) => error,
                        IommuCommandEffectV2::Committed => IommuError::TransportInvalidated,
                        IommuCommandEffectV2::RejectedNoRequestedEffect(_) => {
                            dma_registration_fail_stop()
                        }
                    },
                ))
            }
        }
    }
}

fn strict_dma_map_using(
    enforcement_mode: crate::iommu::backend::IommuEnforcementModeV1,
    op: &IommuMappingIdentityV2,
    map: impl FnOnce(&IommuMappingIdentityV2) -> IommuCommandResultV2,
) -> IommuCommandResultV2 {
    // This gate precedes every backend-visible effect. Only an exact hardware
    // activation epoch can authorize publication of the corresponding DMA
    // capability; unsupported hardware remains Disabled.
    if let Err(error) = enforcement_mode.require_hardware_enforced() {
        return IommuCommandResultV2::rejected_before_request(error);
    }
    map(op)
}

impl Drop for DmaRegistrationPublicationCustodyV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        // Release CAP_TABLES before touching DMA_TABLE/RES in rollback, which
        // preserves the single documented forward lock order.
        drop(
            self.publication
                .take()
                .unwrap_or_else(|| dma_registration_fail_stop()),
        );
        let mut registration = self
            .registration
            .take()
            .unwrap_or_else(|| dma_registration_fail_stop());
        registration.rollback_in_place();
        drop(registration);
        self.terminal = true;
    }
}

#[cold]
#[track_caller]
fn dma_registration_fail_stop() -> ! {
    #[cfg(test)]
    panic!("DMA registration custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::IommuStopReason::DmaRegistration,
        &[],
    );
}

pub(crate) fn binding_has_mapping_dependency(binding: Capability, incarnation: u64) -> bool {
    binding_has_mapping_dependency_for_holder(binding, incarnation, None)
}

pub(crate) fn binding_has_mapping_dependency_for_pid(
    binding: Capability,
    incarnation: u64,
    pid: u32,
) -> bool {
    binding_has_mapping_dependency_for_holder(binding, incarnation, Some(pid))
}

fn binding_has_mapping_dependency_for_holder(
    binding: Capability,
    incarnation: u64,
    pid: Option<u32>,
) -> bool {
    DMA_TABLE.lock().slots.iter().flatten().any(|slot| {
        let (owner, mapping) = match slot {
            DmaSlotV1::Reserved(reserved) => (reserved.owner, None),
            DmaSlotV1::Active(active)
            | DmaSlotV1::Sealed(active)
            | DmaSlotV1::Quarantined { active, .. } => {
                (active.identity.owner, active.mapping.as_ref())
            }
            DmaSlotV1::MapOutcomeUnknown(unknown) => {
                (unknown.identity.owner, Some(&unknown.mapping))
            }
        };
        pid.is_none_or(|pid| pid == owner)
            && mapping
                .and_then(|mapping| mapping.binding.as_ref())
                .is_some_and(|owner| owner.refers_to(binding, incarnation))
    })
}

pub(crate) fn prepare_register_region(
    owner_pid: u32,
    page_caps: &[Capability],
    binding: Capability,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    prepare_registration_inputs(owner_pid, page_caps, Some(binding))
}

/// RAM/publication-only fixture surface. It does not authorize normal DMA,
/// and is absent from production. Existing RAM custody tests keep testing the
/// actual shared capture prefix without being short-circuited by a fake binding.
#[cfg(test)]
pub(crate) fn prepare_ram_inputs_for_test(
    owner_pid: u32,
    page_caps: &[Capability],
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    prepare_registration_inputs(owner_pid, page_caps, None)
}

fn prepare_registration_inputs(
    owner_pid: u32,
    page_caps: &[Capability],
    binding: Option<Capability>,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    prepare_registration_inputs_using(owner_pid, page_caps, binding, capture_registration_binding)
}

#[cfg(test)]
pub(crate) fn prepare_bound_inputs_for_test(
    owner_pid: u32,
    page_caps: &[Capability],
    binding: Capability,
    capture: impl FnOnce(
        u32,
        Capability,
        &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> Result<DmaBindingCustodyV2, DmaError>,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    prepare_registration_inputs_using(owner_pid, page_caps, Some(binding), |pid, binding, caps| {
        capture(pid, binding, caps).map(|binding| RegistrationBindingCaptureV2 { binding })
    })
}

fn prepare_registration_inputs_using(
    owner_pid: u32,
    page_caps: &[Capability],
    binding: Option<Capability>,
    capture: impl FnOnce(
        u32,
        Capability,
        &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    ) -> Result<RegistrationBindingCaptureV2, DmaError>,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    use crate::cap::table::{ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1};
    if owner_pid == 0 || page_caps.is_empty() {
        return Err(DmaError::Invalid);
    }
    if page_caps.len() > MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 {
        return Err(DmaError::TableFull);
    }
    let mut requests = Vec::new();
    #[cfg(not(test))]
    if binding.is_none() {
        return Err(DmaError::InvalidPageCapability);
    }
    requests
        .try_reserve_exact(page_caps.len() + 1)
        .map_err(|_| DmaError::TableFull)?;
    let rights = Rights::R | Rights::W | Rights::M | Rights::D;
    if let Some(binding) = binding {
        if !abi::iommu_control::dma_binding_selector_v2_canonical(binding) {
            return Err(DmaError::InvalidPageCapability);
        }
        let namespace = crate::namespace::binding_or_unbound(owner_pid).pid;
        requests.push(ExactCapabilityMutationRequestV1::scoped(
            owner_pid,
            binding,
            abi::iommu_control::RIGHTS,
            namespace,
            abi::capability::CapabilityDomain::PID,
        ));
    }
    for cap in page_caps {
        if ResId::new(cap.res_id).ty() != 0 {
            return Err(DmaError::InvalidPageCapability);
        }
        requests.push(ExactCapabilityMutationRequestV1::resident(
            owner_pid,
            *cap,
            rights.bits(),
        ));
    }
    let authority = ExactCapabilityMutationAuthorityV1::capture_dma_inputs(owner_pid, &requests)
        .ok_or(DmaError::InvalidPageCapability)?;
    let inputs_owned = match binding {
        Some(binding) => {
            #[cfg(any(test, target_arch = "aarch64"))]
            {
                authority.dma_inputs_match_holder(
                    owner_pid,
                    binding,
                    crate::namespace::binding_or_unbound(owner_pid).pid,
                )
            }
            #[cfg(not(any(test, target_arch = "aarch64")))]
            {
                let _ = binding;
                authority.inputs_owned_by(owner_pid)
            }
        }
        None => authority.inputs_owned_by(owner_pid),
    };
    if !inputs_owned {
        return Err(DmaError::NotOwned);
    }
    let binding = binding
        .map(|binding| capture(owner_pid, binding, &authority))
        .transpose()?;
    // Full holder/RES/MAC/rights authority was captured as one batch. This
    // prefix additionally validates shape and creates the row's backing pins.
    let mut registration = prepare_register_region_with_authorizer(owner_pid, page_caps, |_| true)?;
    registration.input_authority = Some(authority);
    if let Some(binding) = binding {
        registration.binding = Some(binding.binding);
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            registration.address_pin = Some(binding.address_pin);
        }
    }
    Ok(registration)
}

fn prepare_register_region_with_authorizer(
    owner_pid: u32,
    page_caps: &[Capability],
    mut authorize_capability: impl FnMut(Capability) -> bool,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    if owner_pid == 0 || page_caps.is_empty() {
        return Err(DmaError::Invalid);
    }
    let claim_count = page_caps.len();
    if claim_count > MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 {
        return Err(DmaError::TableFull);
    }
    let mut page_pins: Vec<DmaBackingPin> = Vec::new();
    if page_pins.try_reserve_exact(claim_count).is_err() {
        return Err(DmaError::TableFull);
    }

    let required_rights = Rights::R | Rights::W | Rights::M | Rights::D;
    let mut base_pfn: Option<u64> = None;
    for (offset, capability) in page_caps.iter().copied().enumerate() {
        let res = ResId::new(capability.res_id);
        if res.ty() != 0
            || !Rights::from_bits(capability.rights)
                .is_some_and(|rights| rights.contains(required_rights))
            || !authorize_capability(capability)
        {
            return Err(DmaError::InvalidPageCapability);
        }
        let pfn = u64::from(res.payload());
        let expected = match base_pfn {
            Some(base) => base.checked_add(offset as u64).ok_or(DmaError::Overflow)?,
            None => {
                base_pfn = Some(pfn);
                pfn
            }
        };
        if pfn != expected {
            return Err(DmaError::NonContiguous);
        }
        let Some(authority) = RES_TABLE.authority_snapshot_of(res) else {
            crate::serial_println!(
                "[DMA] page authority missing res=0x{:08x} requester={}",
                res.0,
                owner_pid
            );
            return Err(DmaError::NotOwned);
        };
        if authority.meta.owner != owner_pid {
            crate::serial_println!(
                "[DMA] page authority unavailable res=0x{:08x} observed_owner={} requester={}",
                res.0,
                authority.meta.owner,
                owner_pid
            );
            return Err(DmaError::NotOwned);
        }
        if !crate::cap::verify_with_authority(&capability, authority) {
            return Err(DmaError::InvalidPageCapability);
        }
        match RES_TABLE.pin_dependency_authority(res, authority) {
            Ok(pin) if pin.matches_authority_exact(res, authority) => {
                page_pins.push(DmaBackingPin::Owned(pin))
            }
            Ok(_) => dma_registration_fail_stop(),
            Err(_) => {
                crate::serial_println!(
                    "[DMA] page authority changed res=0x{:08x} observed_owner={} requester={}",
                    res.0,
                    authority.meta.owner,
                    owner_pid
                );
                return Err(DmaError::NotOwned);
            }
        }
    }

    let base_pfn = base_pfn.ok_or(DmaError::Invalid)?;
    let page_count = u64::try_from(page_caps.len()).map_err(|_| DmaError::Overflow)?;
    if base_pfn
        .checked_add(page_count)
        .filter(|end| *end <= abi::iommu::DMA_PFN_EXCLUSIVE_END_V1)
        .is_none()
    {
        return Err(DmaError::Overflow);
    }

    reserve_pinned_region(owner_pid, base_pfn, page_count, page_pins)
}

fn reserve_pinned_region(
    owner_pid: u32,
    base_pfn: u64,
    page_count: u64,
    page_pins: Vec<DmaBackingPin>,
) -> Result<DmaRegistrationCustodyV1, DmaError> {
    let (res_id, dma_claim) = allocate_dma_res(owner_pid).map_err(|error| match error {
        DmaError::TableFull => DmaError::TableFull,
        _ => DmaError::ClaimFailed,
    })?;
    let mapping_generation = dma_claim
        .newly_acquired_authority_exact(res_id, owner_pid)
        .and_then(|authority| NonZeroU64::new(authority.incarnation))
        .unwrap_or_else(|| dma_registration_fail_stop());
    let identity = DmaIdentityV1 {
        res: res_id,
        owner: owner_pid,
        base_pfn,
        page_count,
    };
    if let Err(error) = DMA_TABLE.lock().insert_reserved(identity) {
        dma_claim.rollback_capability_publication();
        return Err(match error {
            DmaTableInsertErrorV1::InvalidRange => DmaError::Invalid,
            DmaTableInsertErrorV1::Overlap => DmaError::Overlap,
            DmaTableInsertErrorV1::TableFull => DmaError::TableFull,
        });
    }

    let rights = Rights::R | Rights::W | Rights::M | Rights::D | Rights::S;
    let capability = Capability {
        res_id: res_id.0,
        rights: rights.bits(),
        mac: make_mac(res_id.0, rights.bits()),
    };
    Ok(DmaRegistrationCustodyV1 {
        #[cfg(all(target_arch = "aarch64", not(test)))]
        address_pin: None,
        identity,
        capability,
        page_pins,
        dma_claim: Some(dma_claim),
        mapping_generation,
        input_authority: None,
        binding: None,
        terminal: false,
        _not_send_sync: PhantomData,
    })
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active, not(test)))]
pub(crate) fn prepare_shared_read(
    pid: u32,
    binding: Capability,
    run: SharedReadRun,
) -> Result<
    (
        DmaRegistrationCustodyV1,
        abi::iommu_control::SharedDmaReadReply,
    ),
    DmaError,
> {
    use crate::cap::table::{ExactCapabilityMutationAuthorityV1, ExactCapabilityMutationRequestV1};
    let namespace = crate::namespace::binding_or_unbound(pid).pid;
    let selector = ExactCapabilityMutationRequestV1::scoped(
        pid,
        binding,
        abi::iommu_control::RIGHTS,
        namespace,
        abi::capability::CapabilityDomain::PID,
    );
    let authority = ExactCapabilityMutationAuthorityV1::capture_dma_inputs(pid, &[selector])
        .ok_or(DmaError::NotOwned)?;
    let captured = capture_registration_binding(pid, binding, &authority)?;
    let (iova, bytes, pfn, pages) = (run.iova, run.bytes, run.base_pfn, run.pages);
    let mut pins = Vec::new();
    pins.try_reserve_exact(1).map_err(|_| DmaError::TableFull)?;
    pins.push(DmaBackingPin::Shared(run));
    let mut r = reserve_pinned_region(pid, pfn, pages, pins)?;
    // The holder may retire this lease. It cannot delegate pages, map CPU
    // memory, or use it as the endpoint's bus-master activation capability.
    r.capability.rights = Rights::S.bits();
    r.capability.mac = make_mac(r.identity.res.0, r.capability.rights);
    r.input_authority = Some(authority);
    r.binding = Some(captured.binding);
    r.address_pin = Some(captured.address_pin);
    let lease = r.capability();
    let mapping_generation = r.mapping_generation.get();
    Ok((
        r,
        abi::iommu_control::SharedDmaReadReply {
            lease,
            mapping_generation,
            iova,
            bytes,
        },
    ))
}

fn allocate_dma_res_with_next(
    owner_pid: u32,
    max_attempts: usize,
    mut next_id: impl FnMut() -> u32,
) -> Result<(ResId, DmaResClaimCustodyV1), DmaError> {
    for _ in 0..max_attempts {
        let payload = next_id() & 0x0FFF_FFFF;
        if payload == 0 {
            continue;
        }
        let res = ResId::make(DMA_RESOURCE_TYPE, payload);
        match RES_TABLE.claim_with_publication_custody(res, owner_pid) {
            Ok(custody) => {
                if custody
                    .newly_acquired_authority_exact(res, owner_pid)
                    .is_some()
                {
                    return Ok((res, custody));
                }
                // A same-owner idempotent claim belongs to an older object and
                // is never rebound as a new DMA identity.
                custody.rollback_capability_publication();
            }
            Err(ClaimError::TableFull) => return Err(DmaError::TableFull),
            Err(ClaimError::Conflict(_) | ClaimError::Fenced) => {}
        }
    }
    Err(DmaError::ClaimFailed)
}

fn allocate_dma_res(owner_pid: u32) -> Result<(ResId, DmaResClaimCustodyV1), DmaError> {
    allocate_dma_res_with_next(owner_pid, 1_048_576, || {
        NEXT_DMA_ID.fetch_add(1, Ordering::SeqCst)
    })
}

pub fn lookup_region(res: ResId) -> Option<DmaRegionInfo> {
    DMA_TABLE
        .lock()
        .slots
        .iter()
        .flatten()
        .filter_map(DmaSlotV1::active_identity)
        .find(|identity| identity.res == res)
        .map(Into::into)
}

pub fn snapshot_regions() -> Vec<DmaRegionInfo> {
    DMA_TABLE
        .lock()
        .slots
        .iter()
        .flatten()
        .filter_map(DmaSlotV1::active_identity)
        .map(Into::into)
        .collect()
}

/// Sealed and quarantined rows remain registered for W^X/device-alias safety,
/// but are not returned by active-region lookup or snapshots.
pub fn is_registered_dma_pfn(pfn: u32) -> bool {
    let pfn = u64::from(pfn);
    DMA_TABLE
        .lock()
        .slots
        .iter()
        .flatten()
        .filter_map(DmaSlotV1::registered_identity)
        .any(|identity| {
            let end = identity.base_pfn.saturating_add(identity.page_count);
            pfn >= identity.base_pfn && pfn < end
        })
}

fn destroy_region_with_resource_guard_using(
    res: ResId,
    owner_pid: u32,
    authority: ResAuthoritySnapshotV1,
    resource_guard: ResGenerationGuard<'static, RES_TABLE_SIZE>,
    unmap: impl FnOnce(&IommuMappingIdentityV2, Option<&DmaBoundUnmapCommandV2>) -> IommuCommandResultV2,
) -> Result<ResCommittedReleaseGuard<'static, RES_TABLE_SIZE>, DestroyRegionError> {
    if !resource_guard.matches_authority_exact(res, authority) {
        return Err(DestroyRegionError::ReleaseFailed);
    }
    let sealed = DMA_TABLE
        .lock()
        .seal_exact(res, owner_pid)
        .map_err(|_| DestroyRegionError::NotFound)?;
    if let Some(mapping) = sealed.mapping {
        // Issue a command borrow while the original owner remains sealed,
        // then drop DMA_TABLE before entering its binding Runtime.
        let command = DMA_TABLE.lock().prepare_sealed_unmap_command(sealed);
        let result = match command {
            Ok(command) => unmap(&mapping, command.as_ref()),
            Err(error) => IommuCommandResultV2::rejected_before_request(error),
        };
        if !matches!(
            (result.effect, result.activation_health),
            (
                IommuCommandEffectV2::Committed,
                IommuActivationHealthV2::Healthy
            )
        ) {
            if DMA_TABLE
                .lock()
                .quarantine_sealed_exact(sealed, DmaQuarantineReasonV1::DestroyUnmap(result))
                .is_err()
            {
                dma_registration_fail_stop();
            }
            return Err(DestroyRegionError::Quarantined);
        }
    }
    let active = DMA_TABLE
        .lock()
        .finish_sealed_exact(sealed)
        .unwrap_or_else(|_| dma_registration_fail_stop());
    let identity = active.identity;
    // Exact unmap and row removal precede dependency release. Only then may a
    // backing page be transferred, rotated, reclaimed, or group-exited.
    drop(active);
    let release_custody = resource_guard.commit_release_with_custody();
    crate::serial_println!(
        "[DMA] destroy exact owner={} res=0x{:08x} base_pfn=0x{:x} pages={}",
        owner_pid,
        res.0,
        identity.base_pfn,
        identity.page_count
    );
    Ok(release_custody)
}

pub(crate) fn destroy_region_with_resource_guard(
    res: ResId,
    owner_pid: u32,
    authority: ResAuthoritySnapshotV1,
    resource_guard: ResGenerationGuard<'static, RES_TABLE_SIZE>,
) -> Result<ResCommittedReleaseGuard<'static, RES_TABLE_SIZE>, DestroyRegionError> {
    destroy_region_with_resource_guard_using(
        res,
        owner_pid,
        authority,
        resource_guard,
        |_, command| {
            #[cfg(any(test, target_arch = "aarch64"))]
            {
                command.map_or_else(
                    || IommuCommandResultV2::rejected_before_request(IommuError::NoBinding),
                    super::authority::dma_unmap_v2,
                )
            }
            #[cfg(not(any(test, target_arch = "aarch64")))]
            {
                let _ = command;
                IommuCommandResultV2::rejected_before_request(IommuError::NoBinding)
            }
        },
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cap::res_table::{ResTableError, lock_shared_res_table_test_fixture};
    use crate::iommu::backend::{
        HardwareIommuBackendV1, IommuActivationInvalidationV2, IommuCommandOperationV2,
        IommuCommandRequestV2, IommuEnforcementModeV1,
    };
    use core::cell::Cell;
    use core::num::NonZeroU64;

    fn install_page_cap(owner: u32, pfn: u32) -> Capability {
        crate::cap::init_secret(&[0x51; 32]);
        let res = ResId::make(0, pfn);
        RES_TABLE
            .claim(res, owner)
            .expect("install exact page owner");
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        Capability {
            res_id: res.0,
            rights: rights.bits(),
            mac: make_mac(res.0, rights.bits()),
        }
    }

    fn install_page_caps(owner: u32, base_pfn: u32, count: u32) -> Vec<Capability> {
        (0..count)
            .map(|offset| install_page_cap(owner, base_pfn + offset))
            .collect()
    }

    fn prepare_owned(
        owner: u32,
        base_pfn: u32,
        count: u32,
    ) -> (Vec<Capability>, DmaRegistrationCustodyV1) {
        let caps = install_page_caps(owner, base_pfn, count);
        let registration =
            prepare_register_region_with_authorizer(owner, caps.as_slice(), |_| true)
                .expect("prepare exact-cap DMA registration");
        (caps, registration)
    }

    /// Model-only active mapping with a real binding/RES pin. The caller owns
    /// the shared test fixture; no hardware MAP/UNMAP receipt is inferred.
    pub(crate) fn with_pinned_binding_mapping(
        owner: u32,
        binding: super::super::authority::DmaBindingCustodyV2,
        body: impl FnOnce(&DmaBoundUnmapCommandV2),
    ) {
        let (caps, mut registration) = prepare_owned(owner, 0x00D4_7721, 1);
        let res = ResId::new(registration.capability().res_id);
        let domain = binding.domain();
        registration.binding = Some(binding);
        let authority = registration.exact_mapping_authority(domain).unwrap();
        registration.commit_after_exact_mapping(Some(authority));
        let sealed = DMA_TABLE.lock().seal_exact(res, owner).unwrap();
        let command = DMA_TABLE
            .lock()
            .prepare_sealed_unmap_command(sealed)
            .unwrap()
            .unwrap();
        body(&command);
        drop(command);
        let active = DMA_TABLE.lock().finish_sealed_exact(sealed).unwrap();
        drop(active);
        RES_TABLE.release(res, owner).unwrap();
        release_pages(owner, &caps);
    }

    fn release_pages(owner: u32, caps: &[Capability]) {
        for capability in caps {
            RES_TABLE
                .release(ResId::new(capability.res_id), owner)
                .expect("release test page owner");
        }
    }

    fn fake_mapping_authority(domain_id: u32, pfn: u32) -> IommuMappingAuthorityV2 {
        use abi::iommu::{IommuPerm, PAGE_SIZE};
        IommuMappingAuthorityV2::new(
            IommuDomainIdentityV2::for_test(domain_id, 1),
            NonZeroU64::new(u64::from(pfn) + 1).unwrap(),
            u64::from(pfn) * PAGE_SIZE,
            u64::from(pfn),
            1,
            IommuPerm::R | IommuPerm::W | IommuPerm::DMA,
        )
    }

    fn fake_mapping(domain_id: u32, pfn: u32) -> IommuMappingIdentityV2 {
        fake_mapping_authority(domain_id, pfn).identity()
    }

    fn command_request(
        mapping: IommuMappingIdentityV2,
        sequence: u64,
        operation: IommuCommandOperationV2,
    ) -> IommuCommandRequestV2 {
        IommuCommandRequestV2::new(
            NonZeroU64::new(7).unwrap(),
            NonZeroU64::new(sequence).unwrap(),
            operation,
            mapping,
        )
    }

    fn committed(mapping: IommuMappingIdentityV2) -> IommuCommandResultV2 {
        IommuCommandResultV2::committed(
            command_request(mapping, 1, IommuCommandOperationV2::Map).identity,
        )
    }

    fn rejected(mapping: IommuMappingIdentityV2, error: IommuError) -> IommuCommandResultV2 {
        IommuCommandResultV2::rejected(
            command_request(mapping, 1, IommuCommandOperationV2::Map).identity,
            error,
        )
    }

    #[test]
    fn strict_dma_mapping_gate_is_mutation_zero_without_hardware_enforcement() {
        let mapping = fake_mapping(7, 0x1234);
        let backend_calls = Cell::new(0usize);
        assert_eq!(
            strict_dma_map_using(IommuEnforcementModeV1::Disabled, &mapping, |_| {
                backend_calls.set(backend_calls.get() + 1);
                committed(mapping)
            }),
            IommuCommandResultV2::rejected_before_request(IommuError::HardwareEnforcementRequired)
        );
        assert_eq!(backend_calls.get(), 0);

        let backend_calls = Cell::new(0usize);
        let mode = IommuEnforcementModeV1::HardwareEnforced {
            backend: HardwareIommuBackendV1::Virtio,
            domain_epoch: NonZeroU64::new(1).expect("nonzero fixture epoch"),
        };
        assert_eq!(
            strict_dma_map_using(mode, &mapping, |observed| {
                assert_eq!(*observed, mapping);
                backend_calls.set(backend_calls.get() + 1);
                committed(mapping)
            }),
            committed(mapping)
        );
        assert_eq!(backend_calls.get(), 1);
    }

    #[test]
    fn global_hardware_mode_cannot_replace_exact_domain_authority() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD409_0019;
        const PFN: u32 = 0x00D4_6019;
        let (caps, registration) = prepare_owned(OWNER, PFN, 1);
        assert!(crate::sched::config::claim_generation(OWNER));
        assert!(crate::cap::table::claim_generation(OWNER));
        assert!(crate::sched::config::publish_generation(OWNER));
        assert!(crate::cap::table::publish_generation(OWNER));
        let publication = crate::cap::table::reserve_hidden_publication(
            OWNER,
            registration.capability(),
            abi::namespace::NamespaceId::root(),
            abi::capability::CapabilityDomain::GENERIC,
            true,
        )
        .expect("reserve exact hidden DMA capability publication");
        let mut registration = registration.compose_hidden_capability_reservation(publication);
        let backend_calls = Cell::new(0usize);
        let mode = IommuEnforcementModeV1::HardwareEnforced {
            backend: HardwareIommuBackendV1::Virtio,
            domain_epoch: NonZeroU64::new(2).expect("nonzero fixture epoch"),
        };
        assert_eq!(
            registration.commit_exact_mapping_using(mode, None, |_| {
                backend_calls.set(backend_calls.get() + 1);
                committed(fake_mapping(7, 0x1234))
            }),
            Err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect(
                IommuError::NoBinding
            ))
        );
        assert_eq!(backend_calls.get(), 0);
        drop(registration);
        release_pages(OWNER, &caps);
    }

    #[test]
    fn missing_or_nonresident_page_capability_never_mints_page_authority() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD402_0012;
        const PFN: u32 = 0x00D4_2012;
        let first = install_page_cap(OWNER, PFN);
        let missing_res = ResId::make(0, PFN + 1);
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let missing = Capability {
            res_id: missing_res.0,
            rights: rights.bits(),
            mac: 0,
        };
        assert_eq!(
            prepare_register_region_with_authorizer(OWNER, &[first, missing], |_| true).err(),
            Some(DmaError::NotOwned)
        );
        assert_eq!(RES_TABLE.owner_of(ResId::new(first.res_id)), Some(OWNER));
        assert_eq!(RES_TABLE.owner_of(missing_res), None);
        RES_TABLE
            .release(ResId::new(first.res_id), OWNER)
            .expect("test cleanup");
    }

    #[test]
    fn registration_batch_limit_rejects_oversized_input_before_authorization() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let page = Capability {
            res_id: ResId::make(0, 0x00E0_0000).0,
            rights: rights.bits(),
            mac: 0,
        };
        // The per-request input bound stays independent of the larger global
        // inventory. No page identity is needed for rejection.
        let oversized = alloc::vec![page; MAX_DMA_PAGE_CAPS_PER_REGISTRATION_V1 + 1];
        let mut authorization_calls = 0;
        assert_eq!(
            prepare_register_region_with_authorizer(7, &oversized, |_| {
                authorization_calls += 1;
                false
            })
            .err(),
            Some(DmaError::TableFull)
        );
        assert_eq!(authorization_calls, 0);
    }

    #[test]
    fn caller_cap_table_authorization_and_contiguous_inventory_are_required() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD403_0013;
        const PFN: u32 = 0x00D4_2113;
        let caps = install_page_caps(OWNER, PFN, 2);
        assert_eq!(
            prepare_register_region_with_authorizer(OWNER, &caps, |_| false).err(),
            Some(DmaError::InvalidPageCapability)
        );
        let reversed = [caps[1], caps[0]];
        assert_eq!(
            prepare_register_region_with_authorizer(OWNER, &reversed, |_| true).err(),
            Some(DmaError::NonContiguous)
        );
        release_pages(OWNER, &caps);
    }

    #[test]
    fn active_row_pins_pages_until_exact_destroy_order_completes() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD404_0014;
        const SUCCESSOR: u32 = 0xD405_0015;
        const PFN: u32 = 0x00D4_3014;
        let (caps, registration) = prepare_owned(OWNER, PFN, 1);
        let dma_res = ResId::new(registration.capability().res_id);
        let page_res = ResId::make(0, PFN);
        registration.commit_without_capability_for_test(None);

        assert_eq!(RES_TABLE.owner_of(page_res), Some(OWNER));
        assert_eq!(RES_TABLE.owner_of(dma_res), Some(OWNER));
        assert!(lookup_region(dma_res).is_some());
        assert_eq!(
            RES_TABLE.release(page_res, OWNER),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            RES_TABLE.transfer(page_res, OWNER, SUCCESSOR),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            RES_TABLE.rotate_meta(page_res, OWNER, 7, 9),
            Err(ResTableError::DependencyPinned)
        );
        // Group-exit rejection by an exact dependency pin is covered against
        // an isolated ResTable in
        // `exact_dependency_pin_blocks_every_writer_and_group_exit_mutation_zero`.
        // Do not open the process-wide RES_TABLE group-exit gate here: another
        // host test may hold an unrelated owner operation, which would
        // correctly return `ActiveOperation` before this pin is inspected.

        destroy_region(dma_res, OWNER).expect("exact destroy");
        assert!(!is_registered_dma_pfn(PFN));
        RES_TABLE
            .release(page_res, OWNER)
            .expect("page pin dropped after destroy");
        drop(caps);
    }

    #[test]
    fn allocator_skips_same_owner_legacy_identity_and_claims_fresh_res() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD406_0016;
        const OLD_PAYLOAD: u32 = 0x0D46_0016;
        const FRESH_PAYLOAD: u32 = 0x0D46_0017;
        let old = ResId::make(DMA_RESOURCE_TYPE, OLD_PAYLOAD);
        let fresh = ResId::make(DMA_RESOURCE_TYPE, FRESH_PAYLOAD);
        RES_TABLE
            .claim(old, OWNER)
            .expect("install old DMA identity");
        let mut ids = [OLD_PAYLOAD, FRESH_PAYLOAD].into_iter();
        let (allocated, custody) =
            allocate_dma_res_with_next(OWNER, 2, || ids.next().expect("bounded candidate"))
                .expect("fresh DMA identity");
        assert_eq!(allocated, fresh);
        assert_eq!(RES_TABLE.owner_of(old), Some(OWNER));
        custody.rollback_capability_publication();
        RES_TABLE.release(old, OWNER).expect("old identity cleanup");
    }

    #[test]
    fn destroy_unmap_failure_quarantines_without_releasing_res_or_page_pins() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD407_0017;
        const PFN: u32 = 0x00D4_4017;
        let (caps, registration) = prepare_owned(OWNER, PFN, 1);
        let dma_res = ResId::new(registration.capability().res_id);
        let page_res = ResId::make(0, PFN);
        let mapping_authority = fake_mapping_authority(0xD1A6_2001, PFN);
        let mapping = mapping_authority.identity();
        registration.commit_without_capability_for_test(Some(mapping_authority));

        let authority = RES_TABLE
            .authority_snapshot_of(dma_res)
            .expect("DMA authority");
        let guard = RES_TABLE
            .reserve_authority(dma_res, authority)
            .expect("DMA release guard");
        assert!(matches!(
            destroy_region_with_resource_guard_using(
                dma_res,
                OWNER,
                authority,
                guard,
                |observed, _command| {
                    assert_eq!(*observed, mapping);
                    IommuCommandResultV2::unknown(
                        command_request(mapping, 1, IommuCommandOperationV2::Unmap).identity,
                        IommuError::BackendUnavailable,
                        IommuActivationInvalidationV2::CommandOutcomeUnknown,
                    )
                },
            ),
            Err(DestroyRegionError::Quarantined)
        ));
        assert!(lookup_region(dma_res).is_none());
        assert!(is_registered_dma_pfn(PFN));
        assert_eq!(RES_TABLE.owner_of(dma_res), Some(OWNER));
        assert_eq!(
            RES_TABLE.release(page_res, OWNER),
            Err(ResTableError::DependencyPinned)
        );

        let authority = RES_TABLE
            .authority_snapshot_of(dma_res)
            .expect("retry authority");
        let guard = RES_TABLE
            .reserve_authority(dma_res, authority)
            .expect("retry release guard");
        let custody = destroy_region_with_resource_guard_using(
            dma_res,
            OWNER,
            authority,
            guard,
            |observed, _command| {
                assert_eq!(*observed, mapping);
                IommuCommandResultV2::committed(
                    command_request(mapping, 2, IommuCommandOperationV2::Unmap).identity,
                )
            },
        )
        .expect("explicit retry closes quarantine");
        drop(custody);
        RES_TABLE
            .release(page_res, OWNER)
            .expect("page pin released after retry");
        drop(caps);
    }

    #[test]
    fn definite_map_rejection_releases_all_registration_custody() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD408_0018;
        const PFN: u32 = 0x00D4_5018;
        let (caps, registration) = prepare_owned(OWNER, PFN, 1);
        let dma_res = ResId::new(registration.capability().res_id);
        let page_res = ResId::make(0, PFN);
        assert_eq!(
            registration.attempt_exact_mapping_without_capability_for_test(|observed| {
                assert_eq!(observed.pfn(), u64::from(PFN));
                assert_eq!(RES_TABLE.owner_of(dma_res), Some(u32::MAX));
                assert_eq!(
                    RES_TABLE.release(page_res, OWNER),
                    Err(ResTableError::DependencyPinned)
                );
                rejected(*observed, IommuError::BackendUnavailable)
            }),
            Err(DmaMappingCommitErrorV1::RejectedNoRequestedEffect(
                IommuError::BackendUnavailable
            ))
        );
        assert!(lookup_region(dma_res).is_none());
        assert!(!is_registered_dma_pfn(PFN));
        assert_eq!(RES_TABLE.owner_of(dma_res), Some(0));
        RES_TABLE.release(page_res, OWNER).expect("pin rollback");
        drop(caps);
    }

    #[test]
    fn lost_lane_after_committed_map_reaches_real_dma_quarantine() {
        let _shared_res_table_fixture = lock_shared_res_table_test_fixture();
        const OWNER: u32 = 0xD40B_001B;
        const PFN: u32 = 0x00D4_801B;
        let (caps, registration) = prepare_owned(OWNER, PFN, 1);
        let identity = registration.identity;
        let page_res = ResId::make(0, PFN);
        let submitted = Cell::new(None);
        assert_eq!(
            registration.attempt_exact_mapping_without_capability_for_test(|mapping| {
                let request = command_request(*mapping, 1, IommuCommandOperationV2::Map);
                submitted.set(Some((*mapping, request.identity)));
                crate::iommu::virtio_protocol::finish_backend_command_v2(
                    None,
                    request,
                    IommuCommandResultV2::committed(request.identity),
                )
            }),
            Err(DmaMappingCommitErrorV1::OutcomeUnknown(
                IommuError::TransportInvalidated
            ))
        );
        let (mapping, command_identity) = submitted.get().unwrap();
        {
            let table = DMA_TABLE.lock();
            let quarantine = table
                .slots
                .iter()
                .flatten()
                .find_map(|slot| match slot {
                    DmaSlotV1::MapOutcomeUnknown(row) if row.identity == identity => Some(row),
                    _ => None,
                })
                .expect("committed effect must retain the DMA quarantine row");
            assert_eq!(quarantine.mapping.identity(), mapping);
            assert_eq!(quarantine.command_identity, command_identity);
        }
        assert!(lookup_region(identity.res).is_none());
        assert!(is_registered_dma_pfn(PFN));
        assert_eq!(RES_TABLE.owner_of(identity.res), Some(OWNER));
        assert_eq!(
            RES_TABLE.release(page_res, OWNER),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            RES_TABLE.release(identity.res, OWNER),
            Err(ResTableError::DependencyPinned)
        );

        // Test-only absent-map reconciliation releases the fixture; it is not
        // a production hardware-absence receipt or permission to auto-retry.
        reconcile_map_outcome_unknown_for_test(DmaMapAbsentReceiptForTestV1 {
            identity,
            mapping,
            command_identity,
        })
        .unwrap();
        assert!(!is_registered_dma_pfn(PFN));
        RES_TABLE.release(page_res, OWNER).unwrap();
        drop(caps);
    }

    #[test]
    fn all_dma_states_reject_half_open_pfn_overlap() {
        let identity = DmaIdentityV1 {
            res: ResId::make(DMA_RESOURCE_TYPE, 1),
            owner: 7,
            base_pfn: 0x100,
            page_count: 4,
        };
        let candidate = DmaIdentityV1 {
            res: ResId::make(DMA_RESOURCE_TYPE, 2),
            owner: 8,
            base_pfn: 0x103,
            page_count: 2,
        };
        let make_active = || DmaActiveV1 {
            identity,
            mapping: None,
            page_pins: Vec::new(),
        };
        let states = [
            DmaSlotV1::Reserved(identity),
            DmaSlotV1::Active(make_active()),
            DmaSlotV1::Sealed(make_active()),
            DmaSlotV1::Quarantined {
                active: make_active(),
                reason: DmaQuarantineReasonV1::DestroyUnmap(IommuCommandResultV2::unknown(
                    command_request(fake_mapping(7, 0x100), 1, IommuCommandOperationV2::Unmap)
                        .identity,
                    IommuError::BackendUnavailable,
                    IommuActivationInvalidationV2::CommandOutcomeUnknown,
                )),
            },
        ];
        for state in states {
            let mut table = DmaTable::new();
            table.slots[0] = Some(state);
            assert_eq!(
                table.insert_reserved(candidate),
                Err(DmaTableInsertErrorV1::Overlap)
            );
        }

        let mut adjacent = DmaTable::new();
        adjacent.slots[0] = Some(DmaSlotV1::Reserved(identity));
        let mut after = candidate;
        after.base_pfn = 0x104;
        assert_eq!(adjacent.insert_reserved(after), Ok(()));
    }

    #[test]
    fn local_table_capacity_reserved_rollback_and_pfn_boundary_are_exact() {
        let mut table = DmaTable::new();
        for index in 0..DMA_TABLE_SIZE {
            table
                .insert_reserved(DmaIdentityV1 {
                    res: ResId::make(DMA_RESOURCE_TYPE, (index + 1) as u32),
                    owner: 7,
                    base_pfn: index as u64,
                    page_count: 1,
                })
                .expect("fill local DMA table");
        }
        let overflow = DmaIdentityV1 {
            res: ResId::make(DMA_RESOURCE_TYPE, 0x0fff_fffe),
            owner: 7,
            base_pfn: 0x0fff_fffe,
            page_count: 1,
        };
        assert_eq!(
            table.insert_reserved(overflow),
            Err(DmaTableInsertErrorV1::TableFull)
        );
        let exact = table.slots[0].as_ref().expect("reserved row").identity();
        table
            .rollback_reserved_exact(exact)
            .expect("exact reserved rollback");
        assert!(table.slots[0].is_none());

        let mut boundary = DmaTable::new();
        let out_of_range = DmaIdentityV1 {
            res: ResId::make(DMA_RESOURCE_TYPE, 0x0fff_fffd),
            owner: 7,
            base_pfn: abi::iommu::DMA_PFN_EXCLUSIVE_END_V1,
            page_count: 1,
        };
        assert_eq!(
            boundary.insert_reserved(out_of_range),
            Err(DmaTableInsertErrorV1::InvalidRange)
        );
    }
}

/// Active table origin plus exact RES pin. The table guard is released before Runtime entry.
#[cfg(any(test, target_arch = "aarch64"))]
pub(in crate::iommu) struct DmaDeviceLeaseV1 {
    capability: Capability,
    authority: ResAuthoritySnapshotV1,
    pin: DmaResDependencyPinV1,
    binding: DmaBindingCustodyV2,
    mapping: IommuMappingIdentityV2,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    irq: Option<crate::arch::aarch64::irq::DmaIrqDependencyV2>,
}
#[cfg(any(test, target_arch = "aarch64"))]
impl DmaDeviceLeaseV1 {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(in crate::iommu) fn attach_irq(
        &mut self,
        irq: crate::arch::aarch64::irq::DmaIrqDependencyV2,
    ) -> Result<(), super::authority::Error> {
        if self.irq.is_some() {
            return Err(super::authority::Error::Busy);
        }
        self.irq = Some(irq);
        Ok(())
    }
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(in crate::iommu) fn irq(&self) -> Option<&crate::arch::aarch64::irq::DmaIrqDependencyV2> {
        self.irq.as_ref()
    }
    pub(in crate::iommu) fn binding(&self) -> &DmaBindingCustodyV2 {
        &self.binding
    }
    pub(in crate::iommu) fn mapping(&self) -> IommuMappingIdentityV2 {
        self.mapping
    }
    pub(in crate::iommu) fn capability(&self) -> Capability {
        self.capability
    }
    pub(in crate::iommu) fn current_for(&self, pid: u32, cap: Capability) -> bool {
        self.capability == cap
            && self.authority.meta.owner == pid
            && self.mapping.mapping_generation().get() == self.authority.incarnation
            && self
                .pin
                .matches_authority_exact(ResId::new(cap.res_id), self.authority)
    }
}
#[cfg(any(test, target_arch = "aarch64"))]
pub(in crate::iommu) fn capture_device_lease_v1(
    pid: u32,
    cap: Capability,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<DmaDeviceLeaseV1, super::authority::Error> {
    use super::authority::Error;
    let authority = caps.authority_for(cap).ok_or(Error::Permission)?;
    if !caps.inputs_owned_by(pid)
        || !caps.revalidate_all()
        || authority.meta.owner != pid
        || ResId::new(cap.res_id).ty() != DMA_RESOURCE_TYPE
    {
        return Err(Error::Permission);
    }
    let pin = RES_TABLE
        .pin_dependency_authority(ResId::new(cap.res_id), authority)
        .map_err(|_| Error::Permission)?;
    let table = DMA_TABLE.lock();
    let active = table
        .slots
        .iter()
        .flatten()
        .find_map(|s| match s {
            DmaSlotV1::Active(a) if a.identity.res.0 == cap.res_id && a.identity.owner == pid => {
                Some(a)
            }
            _ => None,
        })
        .ok_or(Error::Permission)?;
    let mapping = active.mapping.as_ref().ok_or(Error::Unavailable)?;
    if !mapping.identity.perm().contains(abi::iommu::IommuPerm::W)
        || mapping.identity.mapping_generation().get() != authority.incarnation
    {
        return Err(Error::Permission);
    }
    let binding = mapping
        .binding
        .as_ref()
        .ok_or(Error::Unavailable)?
        .borrow_for_mapping(mapping.identity)
        .map_err(|_| Error::Permission)?;
    Ok(DmaDeviceLeaseV1 {
        capability: cap,
        authority,
        pin,
        binding,
        mapping: mapping.identity,
        #[cfg(all(target_arch = "aarch64", not(test)))]
        irq: None,
    })
}

#[cfg(test)]
pub fn destroy_region(res: ResId, owner_pid: u32) -> Result<(), DestroyRegionError> {
    let authority = RES_TABLE
        .authority_snapshot_of(res)
        .ok_or(DestroyRegionError::NotFound)?;
    if authority.meta.owner != owner_pid {
        return Err(DestroyRegionError::NotFound);
    }
    let guard = RES_TABLE
        .reserve_authority(res, authority)
        .map_err(|_| DestroyRegionError::ReleaseFailed)?;
    destroy_region_with_resource_guard(res, owner_pid, authority, guard).map(drop)
}

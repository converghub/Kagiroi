#![allow(dead_code)]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;

use abi::proof::Digest256;

use crate::bootinfo::{
    BootDmaPoolGrantError, BootDmaPoolGrantsView, BootDmaPoolProvenanceV1, BootInfo,
};
use crate::cap::{Capability, Rights};
use crate::resid::ResId;
use crate::{Error, Result, register_dma_cap};

mod device_gate;
mod polling_endpoint;
pub use polling_endpoint::{BoundPciEndpoint, PollingEndpointDma};
mod owned_ram;
pub use device_gate::{DmaDeviceGatePhase, EndpointDmaDeviceGate, EndpointDmaIdentityV1};

const DISPLAY_DMA_POOL_PAGES_V1: usize = 18;
const GPU_VRING_PAGES_V1: usize = 2;
// Preserve the issued role-free boot pool geometry. This unused prefix issues
// no GPU lease; one-arena GPU backing comes only from caller-owned allocation.
const DISPLAY_DMA_UNUSED_PREFIX_PAGES_V1: usize = 2;
const INPUT_VRING_PAGES_V1: usize = 8;
const DISPLAY_STORAGE_VRING_PAGES_V1: usize = 4;
const LINUX_STORAGE_DATA_PAGES_V1: usize = 4;
/// Exact StorageOS virtio-blk queue grant.  The role intentionally carries no
/// spare pages: expanding this authority requires a new typed role/grant.
pub const STORAGE_QUEUE_PAGES_V1: usize = 4;
/// The build-volume driver can lease one contiguous request window in addition
/// to its queue. Only caller-owned RAM can supply this role.
pub const STORAGE_BUILD_QUEUE_PAGES_V1: usize = 20;
const NETWORK_VRING_PAGES_V1: usize = abi::net::NETWORK_DMA_LEGACY_PAGES;
const SURFACE_POOL_PAGES_V1: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaCapabilityRoleV1 {
    GpuDeviceBacking,
    InputVring,
    NetworkVring,
    StorageQueue,
    DisplayStorageVring,
    LinuxStorageData,
    StorageBuildQueue,
    StorageBulkBuildQueue,
    StoragePackageQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageQueueLayoutV1 {
    Standard,
    BuildVolume,
    BulkBuildVolume,
    /// Owned RAM for a bound device serving the optional package window.
    /// The standard boot grant retains its original size.
    PackageStore,
}

impl StorageQueueLayoutV1 {
    pub const fn pages(self) -> usize {
        match self {
            Self::Standard => STORAGE_QUEUE_PAGES_V1,
            Self::BuildVolume => STORAGE_BUILD_QUEUE_PAGES_V1,
            Self::PackageStore => {
                STORAGE_QUEUE_PAGES_V1 + abi::storage::store_pages::WINDOW_PAGES / 4
            }
            Self::BulkBuildVolume => {
                STORAGE_QUEUE_PAGES_V1 + abi::storage::workspace_pages::WRITE_WINDOW_PAGES
            }
        }
    }

    pub const fn role(self) -> DmaCapabilityRoleV1 {
        match self {
            Self::Standard => DmaCapabilityRoleV1::StorageQueue,
            Self::BuildVolume => DmaCapabilityRoleV1::StorageBuildQueue,
            Self::BulkBuildVolume => DmaCapabilityRoleV1::StorageBulkBuildQueue,
            Self::PackageStore => DmaCapabilityRoleV1::StoragePackageQueue,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaArenaError {
    InvalidBootInfo,
    MissingGrantRecord,
    CallerIdentityUnavailable,
    PermissionDenied,
    InvalidGrantSchema,
    InvalidGrantDigest,
    InvalidGrantRange,
    DuplicateGrant,
    OverlappingGrant,
    StaleProvenance,
    NonContiguous,
    MissingDmaRights,
    MissingRole,
    DuplicateRole,
    InvalidPartition,
    AlreadyLeased,
    LeaseIdExhausted,
    AllocationFailed,
    // The larger optional queue acquired no RAM and left no outstanding role.
    QueueCapacityUnavailable,
    DoubleReturn,
    UseAfterRetire,
    WrongArena,
    RamPreparationIncomplete,
    RamClaimObservationInvalid,
    RamAllocatorUnavailable,
}

/// One contiguous CPU-composited framebuffer staging area and control queue.
/// Offsets borrow parts of one lease; they never create separate DMA regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuDmaBackingLayoutV1 {
    width: u32,
    height: u32,
    stride_bytes: u32,
    framebuffer_bytes: usize,
    framebuffer_pages: usize,
    resource_pages: usize,
    total_pages: usize,
}
impl GpuDmaBackingLayoutV1 {
    pub fn for_framebuffer(width: u32, height: u32, stride_bytes: u32) -> Option<Self> {
        Self::with_resource_pages(width, height, stride_bytes, 0)
    }
    /// Additional guest-owned DMA pages between the scanout backing and the control ring.
    pub fn with_resource_pages(
        width: u32,
        height: u32,
        stride_bytes: u32,
        resource_pages: usize,
    ) -> Option<Self> {
        if width == 0
            || height == 0
            || stride_bytes % 4 != 0
            || stride_bytes < width.checked_mul(4)?
        {
            return None;
        }
        let bytes = u64::from(stride_bytes).checked_mul(u64::from(height))?;
        let framebuffer_pages = usize::try_from(bytes.checked_add(4095)? / 4096).ok()?;
        let total_pages = framebuffer_pages
            .checked_add(resource_pages)?
            .checked_add(GPU_VRING_PAGES_V1)?;
        if total_pages > abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1
            || total_pages > abi::iommu_control::MAX_DMA_REGISTRATION_PAGES_V2
        {
            return None;
        }
        Some(Self {
            width,
            height,
            stride_bytes,
            framebuffer_bytes: usize::try_from(bytes).ok()?,
            framebuffer_pages,
            resource_pages,
            total_pages,
        })
    }
    /// The first of `candidates` (resource pages, most complete first) that
    /// one allocation and one registration can hold, with its position.
    pub fn first_fitting(
        width: u32,
        height: u32,
        stride_bytes: u32,
        candidates: &[usize],
    ) -> Option<(usize, Self)> {
        candidates.iter().enumerate().find_map(|(index, pages)| {
            Some((
                index,
                Self::with_resource_pages(width, height, stride_bytes, *pages)?,
            ))
        })
    }
    pub fn dimensions(self) -> (u32, u32, u32) {
        (self.width, self.height, self.stride_bytes)
    }
    pub fn framebuffer_bytes(self) -> usize {
        self.framebuffer_bytes
    }
    pub fn framebuffer_pages(self) -> usize {
        self.framebuffer_pages
    }
    pub fn resource_pages(self) -> usize {
        self.resource_pages
    }
    pub fn queue_offset(self) -> usize {
        (self.framebuffer_pages + self.resource_pages) * 4096
    }
    pub fn total_pages(self) -> usize {
        self.total_pages
    }
}

/// Retain one exact caller-owned allocation for the complete GPU DMA lifetime.
/// A Binding, target publication, IRQ and device gate remain independently required.
///
/// # Safety
/// `boot` must be the current immutable, mapped BootInfo for the caller.
pub unsafe fn lease_gpu_dma_backing(
    boot: &BootInfo,
    layout: GpuDmaBackingLayoutV1,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    if !boot.is_valid_tlv() {
        return Err(DmaArenaError::InvalidBootInfo);
    }
    if !boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1) {
        return Err(DmaArenaError::RamAllocatorUnavailable);
    }
    owned_ram::lease_gpu_backing_ram(layout)
}

impl From<BootDmaPoolGrantError> for DmaArenaError {
    fn from(value: BootDmaPoolGrantError) -> Self {
        match value {
            BootDmaPoolGrantError::MissingRecord => Self::MissingGrantRecord,
            BootDmaPoolGrantError::InvalidSchema => Self::InvalidGrantSchema,
            BootDmaPoolGrantError::InvalidDigest => Self::InvalidGrantDigest,
            BootDmaPoolGrantError::InvalidRange => Self::InvalidGrantRange,
            BootDmaPoolGrantError::DuplicateGrant => Self::DuplicateGrant,
            BootDmaPoolGrantError::OverlappingGrant => Self::OverlappingGrant,
            BootDmaPoolGrantError::StaleGeneration => Self::StaleProvenance,
            BootDmaPoolGrantError::NonContiguous => Self::NonContiguous,
            BootDmaPoolGrantError::MissingDmaRights => Self::MissingDmaRights,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArenaProvenance {
    BootGrant {
        record_identity: Digest256,
        canonical_digest: Digest256,
        grantor_pid: u32,
    },
    /// Runtime allocation is not a synthetic BootInfo grant or producer hash.
    CallerOwnedRam {
        owner_pid: u32,
        plan: owned_ram::OwnedRamPlanV1,
    },
}

impl From<BootDmaPoolProvenanceV1> for ArenaProvenance {
    fn from(value: BootDmaPoolProvenanceV1) -> Self {
        Self::BootGrant {
            record_identity: value.record_identity,
            canonical_digest: value.canonical_digest,
            grantor_pid: value.grantor_pid,
        }
    }
}

struct RoleSlot {
    role: DmaCapabilityRoleV1,
    generation: u32,
    caps: Vec<Capability>,
    active_lease: Option<u64>,
    active_parts: u8,
    quarantined_parts: u8,
    retired: bool,
}

struct DmaArenaInner {
    provenance: ArenaProvenance,
    roles: Vec<RoleSlot>,
    next_lease_id: u64,
    owned_ram: Option<owned_ram::OwnedRamPreparationV1>,
}

/// libOS policy arena for immutable BootInfo grants or retained caller-owned RAM. The arena is
/// deliberately non-`Copy` and non-`Clone`; only leases share its state.
struct DmaCapabilityArena {
    inner: Arc<spin::Mutex<DmaArenaInner>>,
}

/// Exact, role-bound authority. It must be retained for the full lifetime of
/// every DMA registration derived from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegistrationCustodyStateV2 {
    Unregistered,
    Attempted,
    Registered,
    Unknown,
}

pub struct DmaCapabilityLease {
    inner: Arc<spin::Mutex<DmaArenaInner>>,
    provenance: ArenaProvenance,
    role: DmaCapabilityRoleV1,
    generation: u32,
    lease_id: u64,
    part: u8,
    caps: Vec<Capability>,
    retired: bool,
    registration_state: RegistrationCustodyStateV2,
    // Explicit selector only. Kernel capability and activation checks supply
    // authority; neither a role nor a BootInfo digest chooses a domain.
    iommu_binding: Option<Capability>,
}

impl DmaCapabilityArena {
    unsafe fn from_bootinfo(
        boot: &BootInfo,
        caller_pid: u32,
    ) -> core::result::Result<Self, DmaArenaError> {
        unsafe {
            let view = boot.dma_pool_grants_view().map_err(DmaArenaError::from)?;
            let fb = boot.fb_info();
            let fb_bytes = u64::from(fb.pitch)
                .checked_mul(u64::from(fb.height))
                .ok_or(DmaArenaError::InvalidPartition)?;
            let fb_pages = fb_bytes
                .checked_add(4095)
                .ok_or(DmaArenaError::InvalidPartition)?
                / 4096;
            let fb_pages =
                usize::try_from(fb_pages).map_err(|_| DmaArenaError::InvalidPartition)?;
            Self::from_grant_view(view, fb.fb_range_cap.res_id, fb_pages, caller_pid)
        }
    }

    fn from_grant_view(
        view: BootDmaPoolGrantsView<'_>,
        fb_res_id: u32,
        fb_page_count: usize,
        caller_pid: u32,
    ) -> core::result::Result<Self, DmaArenaError> {
        let mut roles = Vec::new();
        roles
            .try_reserve_exact(view.entries.len().saturating_add(3))
            .map_err(|_| DmaArenaError::AllocationFailed)?;
        for entry in view.entries.iter().copied() {
            if entry.owner_pid != caller_pid {
                continue;
            }
            let start =
                usize::try_from(entry.offset).map_err(|_| DmaArenaError::InvalidGrantRange)?;
            let count =
                usize::try_from(entry.count).map_err(|_| DmaArenaError::InvalidGrantRange)?;
            let end = start
                .checked_add(count)
                .ok_or(DmaArenaError::InvalidGrantRange)?;
            let caps = view
                .caps
                .get(start..end)
                .ok_or(DmaArenaError::InvalidGrantRange)?;
            let is_framebuffer = entry.owner_pid == crate::spawn_policy::DISPLAYOS_PID
                && count == fb_page_count
                && fb_page_count != 0
                && caps.first().is_some_and(|cap| cap.res_id == fb_res_id);
            if is_framebuffer {
                // The immutable boot framebuffer remains CPU drawing data.
                // It is never a GPU DMA role or a fallback for owned backing.
                continue;
            }
            match (entry.owner_pid, count) {
                (crate::spawn_policy::DISPLAYOS_PID, DISPLAY_DMA_POOL_PAGES_V1) => {
                    let mut cursor = DISPLAY_DMA_UNUSED_PREFIX_PAGES_V1;
                    for (role, role_count) in [
                        (DmaCapabilityRoleV1::InputVring, INPUT_VRING_PAGES_V1),
                        (
                            DmaCapabilityRoleV1::DisplayStorageVring,
                            DISPLAY_STORAGE_VRING_PAGES_V1,
                        ),
                        (
                            DmaCapabilityRoleV1::LinuxStorageData,
                            LINUX_STORAGE_DATA_PAGES_V1,
                        ),
                    ] {
                        let next = cursor
                            .checked_add(role_count)
                            .ok_or(DmaArenaError::InvalidPartition)?;
                        Self::push_role(
                            &mut roles,
                            role,
                            entry.generation,
                            caps.get(cursor..next)
                                .ok_or(DmaArenaError::InvalidPartition)?,
                        )?;
                        cursor = next;
                    }
                    if cursor != caps.len() {
                        return Err(DmaArenaError::InvalidPartition);
                    }
                }
                (crate::spawn_policy::STORAGEOS_PID, STORAGE_QUEUE_PAGES_V1) => {
                    Self::push_role(
                        &mut roles,
                        DmaCapabilityRoleV1::StorageQueue,
                        entry.generation,
                        caps,
                    )?;
                }
                (
                    crate::spawn_policy::NETWORKOS_PID,
                    NETWORK_VRING_PAGES_V1 | abi::net::NETWORK_DMA_BURST_PAGES,
                ) => {
                    Self::push_role(
                        &mut roles,
                        DmaCapabilityRoleV1::NetworkVring,
                        entry.generation,
                        caps,
                    )?;
                }
                (crate::spawn_policy::DISPLAYOS_PID, SURFACE_POOL_PAGES_V1) => {
                    // Ordinary CPU compositor storage; no live surface DMA
                    // consumer exists and no DMA role/lease is issued.
                }
                _ => return Err(DmaArenaError::InvalidPartition),
            }
        }
        Ok(Self {
            inner: Arc::new(spin::Mutex::new(DmaArenaInner {
                provenance: view.provenance.into(),
                roles,
                next_lease_id: 1,
                owned_ram: None,
            })),
        })
    }

    fn push_role(
        roles: &mut Vec<RoleSlot>,
        role: DmaCapabilityRoleV1,
        generation: u32,
        caps: &[Capability],
    ) -> core::result::Result<(), DmaArenaError> {
        if roles.iter().any(|slot| slot.role == role) {
            return Err(DmaArenaError::DuplicateRole);
        }
        let mut owned_caps = Vec::new();
        owned_caps
            .try_reserve_exact(caps.len())
            .map_err(|_| DmaArenaError::AllocationFailed)?;
        owned_caps.extend_from_slice(caps);
        roles.push(RoleSlot {
            role,
            generation,
            caps: owned_caps,
            active_lease: None,
            active_parts: 0,
            quarantined_parts: 0,
            retired: false,
        });
        Ok(())
    }

    fn provenance(&self) -> ArenaProvenance {
        self.inner.lock().provenance
    }

    fn lease(
        &self,
        role: DmaCapabilityRoleV1,
    ) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
        let mut inner = self.inner.lock();
        if inner.owned_ram.as_ref().is_some_and(|ram| !ram.is_ready()) {
            return Err(DmaArenaError::RamPreparationIncomplete);
        }
        let lease_id = inner.next_lease_id;
        let next_lease_id = lease_id
            .checked_add(1)
            .ok_or(DmaArenaError::LeaseIdExhausted)?;
        let slot_index = inner
            .roles
            .iter()
            .position(|slot| slot.role == role)
            .ok_or(DmaArenaError::MissingRole)?;
        if inner.roles[slot_index].retired {
            return Err(DmaArenaError::UseAfterRetire);
        }
        if inner.roles[slot_index].active_lease.is_some() {
            return Err(DmaArenaError::AlreadyLeased);
        }
        let mut caps = Vec::new();
        caps.try_reserve_exact(inner.roles[slot_index].caps.len())
            .map_err(|_| DmaArenaError::AllocationFailed)?;
        caps.extend_from_slice(&inner.roles[slot_index].caps);
        let generation = inner.roles[slot_index].generation;
        let provenance = inner.provenance;
        inner.roles[slot_index].active_lease = Some(lease_id);
        inner.roles[slot_index].active_parts = 1;
        inner.roles[slot_index].quarantined_parts = 0;
        inner.next_lease_id = next_lease_id;
        drop(inner);
        Ok(DmaCapabilityLease {
            inner: Arc::clone(&self.inner),
            provenance,
            role,
            generation,
            lease_id,
            part: 1,
            caps,
            retired: false,
            registration_state: RegistrationCustodyStateV2::Unregistered,
            iommu_binding: None,
        })
    }
}

impl DmaCapabilityLease {
    /// Consume the exact eight-page input inventory into two disjoint queue
    /// leases. The parent role remains excluded until both parts close known.
    pub fn split_input_queues(mut self) -> Result<[Self; 2]> {
        let pages = self.page_caps().map_err(|_| Error::PermissionDenied)?;
        if self.role != DmaCapabilityRoleV1::InputVring
            || pages.len() != INPUT_VRING_PAGES_V1
            || self.registration_state != RegistrationCustodyStateV2::Unregistered
            || self.iommu_binding.is_some()
            || self.part != 1
        {
            return Err(Error::PermissionDenied);
        }
        let queue_pages = INPUT_VRING_PAGES_V1 / 2;
        let mut first = Vec::new();
        let mut second = Vec::new();
        first
            .try_reserve_exact(queue_pages)
            .map_err(|_| Error::IOError)?;
        second
            .try_reserve_exact(queue_pages)
            .map_err(|_| Error::IOError)?;
        first.extend_from_slice(&pages[..queue_pages]);
        second.extend_from_slice(&pages[queue_pages..]);
        let mut inner = self.inner.lock();
        let slot = inner
            .roles
            .iter_mut()
            .find(|slot| {
                slot.role == self.role
                    && slot.generation == self.generation
                    && slot.active_lease == Some(self.lease_id)
                    && slot.active_parts == 1
                    && slot.quarantined_parts == 0
                    && !slot.retired
                    && slot.caps == self.caps
            })
            .ok_or(Error::PermissionDenied)?;
        slot.active_parts = 3;
        self.retired = true;
        drop(inner);
        let child = |part, caps| Self {
            inner: Arc::clone(&self.inner),
            provenance: self.provenance,
            role: self.role,
            generation: self.generation,
            lease_id: self.lease_id,
            part,
            caps,
            retired: false,
            registration_state: RegistrationCustodyStateV2::Unregistered,
            iommu_binding: None,
        };
        Ok([child(1, first), child(2, second)])
    }

    /// Select an exact delegated binding before registration. This local shape
    /// check grants no Kernel authority and never substitutes a numeric domain.
    pub fn with_iommu_binding(mut self, binding: Capability) -> Result<Self> {
        self.page_caps().map_err(|_| Error::PermissionDenied)?;
        if self.registration_state != RegistrationCustodyStateV2::Unregistered
            || self.iommu_binding.is_some()
            || !abi::iommu_control::dma_binding_selector_v2_canonical(binding)
        {
            return Err(Error::PermissionDenied);
        }
        self.iommu_binding = Some(binding);
        Ok(self)
    }

    pub fn role(&self) -> DmaCapabilityRoleV1 {
        self.role
    }

    pub fn page_caps(&self) -> core::result::Result<&[Capability], DmaArenaError> {
        if self.retired {
            return Err(DmaArenaError::UseAfterRetire);
        }
        let inner = self.inner.lock();
        if inner.provenance != self.provenance {
            return Err(DmaArenaError::WrongArena);
        }
        let active = inner.roles.iter().any(|slot| {
            slot.role == self.role
                && slot.generation == self.generation
                && slot.active_lease == Some(self.lease_id)
                && slot.active_parts & self.part != 0
                && !slot.retired
        });
        if !active {
            return Err(DmaArenaError::UseAfterRetire);
        }
        Ok(&self.caps)
    }

    pub fn return_exact(&mut self) -> core::result::Result<(), DmaArenaError> {
        if self.retired {
            return Err(DmaArenaError::DoubleReturn);
        }
        if self.registration_state != RegistrationCustodyStateV2::Unregistered {
            return Err(DmaArenaError::UseAfterRetire);
        }
        let mut inner = self.inner.lock();
        if inner.provenance != self.provenance {
            return Err(DmaArenaError::WrongArena);
        }
        let slot = inner
            .roles
            .iter_mut()
            .find(|slot| slot.role == self.role && slot.generation == self.generation)
            .ok_or(DmaArenaError::WrongArena)?;
        if slot.active_lease != Some(self.lease_id)
            || slot.active_parts & self.part == 0
            || slot.quarantined_parts & self.part != 0
        {
            return Err(DmaArenaError::UseAfterRetire);
        }
        slot.active_parts &= !self.part;
        if slot.active_parts == 0 {
            slot.active_lease = None;
        }
        self.retired = true;
        Ok(())
    }

    fn commit_registered_infallible(&mut self) {
        // Every invariant is checked before SYS_EXO_REGISTER_DMA_V2. Keep the
        // post-syscall suffix strictly infallible: no lock, allocation,
        // assertion, or Result-producing state transition belongs here.
        self.registration_state = RegistrationCustodyStateV2::Registered;
    }

    fn quarantine_abandoned_registration(&mut self) {
        if self.retired {
            return;
        }
        let mut inner = self.inner.lock();
        if let Some(slot) = inner.roles.iter_mut().find(|slot| {
            slot.role == self.role
                && slot.generation == self.generation
                && slot.active_lease == Some(self.lease_id)
                && slot.active_parts & self.part != 0
        }) {
            slot.quarantined_parts |= self.part;
            slot.retired = true;
        }
        self.retired = true;
    }
}

impl Drop for DmaCapabilityLease {
    fn drop(&mut self) {
        if !self.retired {
            if self.registration_state != RegistrationCustodyStateV2::Unregistered {
                // Drop cannot truthfully report revoke failure. Keep the
                // kernel registration untouched and permanently quarantine
                // this local role until process teardown. Normal closeout must
                // use DmaManager::unregister_region.
                self.quarantine_abandoned_registration();
            } else {
                let _ = self.return_exact();
            }
        }
    }
}

static BOOT_DMA_ARENA: spin::Mutex<Option<DmaCapabilityArena>> = spin::Mutex::new(None);

/// Lease a DMA role using the current BootInfo's explicit ABI contract.
/// StorageOS with the unmapped-RAM feature owns a bounded runtime allocation;
/// non-advertising BootInfo and the other roles use their existing boot grants.
/// An allocation or observation error never falls back to a boot grant.
///
/// # Safety
/// `boot` must be the current immutable, mapped BootInfo for the caller.
pub unsafe fn lease_boot_dma_role(
    boot: &BootInfo,
    role: DmaCapabilityRoleV1,
) -> core::result::Result<DmaCapabilityLease, DmaArenaError> {
    if !boot.is_valid_tlv() {
        return Err(DmaArenaError::InvalidBootInfo);
    }
    let owned_ram = boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1);
    match role {
        DmaCapabilityRoleV1::StorageQueue if owned_ram => {
            return owned_ram::lease_storage_queue_ram(StorageQueueLayoutV1::Standard);
        }
        DmaCapabilityRoleV1::StoragePackageQueue => {
            if !owned_ram {
                return Err(DmaArenaError::RamAllocatorUnavailable);
            }
            return owned_ram::lease_storage_queue_ram(StorageQueueLayoutV1::PackageStore);
        }
        DmaCapabilityRoleV1::StorageBuildQueue | DmaCapabilityRoleV1::StorageBulkBuildQueue => {
            if !owned_ram {
                return Err(DmaArenaError::RamAllocatorUnavailable);
            }
            let layout = if role == DmaCapabilityRoleV1::StorageBulkBuildQueue {
                StorageQueueLayoutV1::BulkBuildVolume
            } else {
                StorageQueueLayoutV1::BuildVolume
            };
            return owned_ram::lease_storage_queue_ram(layout);
        }
        _ => {}
    }
    unsafe {
        let caller_pid =
            kagiroi_rt::process::getpid().map_err(|_| DmaArenaError::CallerIdentityUnavailable)?;
        if expected_role_owner(role) != caller_pid {
            return Err(DmaArenaError::PermissionDenied);
        }
        let candidate = DmaCapabilityArena::from_bootinfo(boot, caller_pid)?;
        let candidate_provenance = candidate.provenance();
        let mut global = BOOT_DMA_ARENA.lock();
        if let Some(arena) = global.as_ref() {
            if arena.provenance() != candidate_provenance {
                return Err(DmaArenaError::StaleProvenance);
            }
            return arena.lease(role);
        }
        let lease = candidate.lease(role)?;
        *global = Some(candidate);
        Ok(lease)
    }
}

fn expected_role_owner(role: DmaCapabilityRoleV1) -> u32 {
    match role {
        DmaCapabilityRoleV1::StorageQueue
        | DmaCapabilityRoleV1::StoragePackageQueue
        | DmaCapabilityRoleV1::StorageBuildQueue
        | DmaCapabilityRoleV1::StorageBulkBuildQueue => crate::spawn_policy::STORAGEOS_PID,
        DmaCapabilityRoleV1::NetworkVring => crate::spawn_policy::NETWORKOS_PID,
        DmaCapabilityRoleV1::GpuDeviceBacking
        | DmaCapabilityRoleV1::InputVring
        | DmaCapabilityRoleV1::DisplayStorageVring
        | DmaCapabilityRoleV1::LinuxStorageData => crate::spawn_policy::DISPLAYOS_PID,
    }
}

#[cfg(test)]
fn arena_for_test(role: DmaCapabilityRoleV1, caps: &[Capability]) -> DmaCapabilityArena {
    let mut owned_caps = Vec::new();
    owned_caps.extend_from_slice(caps);
    let provenance = ArenaProvenance::BootGrant {
        record_identity: Digest256::from_bytes([1; 32]),
        canonical_digest: Digest256::from_bytes([2; 32]),
        grantor_pid: crate::spawn_policy::DISPLAYOS_PID,
    };
    DmaCapabilityArena {
        inner: Arc::new(spin::Mutex::new(DmaArenaInner {
            provenance,
            roles: alloc::vec![RoleSlot {
                role,
                generation: abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1,
                caps: owned_caps,
                active_lease: None,
                active_parts: 0,
                quarantined_parts: 0,
                retired: false,
            }],
            next_lease_id: 1,
            owned_ram: None,
        })),
    }
}

#[cfg(test)]
pub(crate) fn lease_for_test(role: DmaCapabilityRoleV1, caps: &[Capability]) -> DmaCapabilityLease {
    arena_for_test(role, caps)
        .lease(role)
        .expect("test DMA lease")
}

/// DMA 対象となる物理領域と対応 Capability を保持するエントリ。
struct DmaRegistration {
    capability: Capability,
    phys_pfn: u64,
    page_count: u64,
    lease: DmaCapabilityLease,
}

impl DmaRegistration {
    fn capability(&self) -> Capability {
        self.capability
    }

    fn phys_pfn(&self) -> u64 {
        self.phys_pfn
    }

    fn page_count(&self) -> u64 {
        self.page_count
    }

    fn page_caps(&self) -> &[Capability] {
        // A registered lease remains active until this registration is dropped.
        &self.lease.caps
    }

    fn prepare_exact_close(&self) -> core::result::Result<usize, DmaArenaError> {
        if self.lease.retired
            || self.lease.registration_state != RegistrationCustodyStateV2::Registered
        {
            return Err(DmaArenaError::UseAfterRetire);
        }
        let inner = self.lease.inner.lock();
        if inner.provenance != self.lease.provenance {
            return Err(DmaArenaError::WrongArena);
        }
        inner
            .roles
            .iter()
            .position(|slot| {
                slot.role == self.lease.role
                    && slot.generation == self.lease.generation
                    && slot.active_lease == Some(self.lease.lease_id)
                    && slot.active_parts & self.lease.part != 0
                    && slot.quarantined_parts & self.lease.part == 0
            })
            .ok_or(DmaArenaError::UseAfterRetire)
    }

    fn complete_exact_close_infallible(&mut self, slot_index: usize) {
        let mut inner = self.lease.inner.lock();
        // prepare_exact_close fixed this immutable role index before the
        // revoke syscall; roles are never inserted or removed afterward.
        let slot = unsafe { inner.roles.get_unchecked_mut(slot_index) };
        slot.active_parts &= !self.lease.part;
        if slot.active_parts == 0 {
            slot.active_lease = None;
        }
        self.lease.registration_state = RegistrationCustodyStateV2::Unregistered;
        self.lease.retired = true;
    }
}

fn register_dma_lease(lease: DmaCapabilityLease) -> Result<DmaRegistration> {
    register_dma_lease_with(lease, |caps, binding| {
        #[cfg(test)]
        if let Some(mock) = *MOCK_REGISTER_DMA.lock().unwrap() {
            return mock(caps);
        }
        register_dma_cap(caps, binding)
    })
}

fn register_dma_lease_with(
    mut lease: DmaCapabilityLease,
    invoke: impl FnOnce(&[Capability], Option<Capability>) -> Result<Capability>,
) -> Result<DmaRegistration> {
    let (phys_pfn, page_count) =
        validate_page_caps(lease.page_caps().map_err(|error| match error {
            DmaArenaError::MissingDmaRights
            | DmaArenaError::StaleProvenance
            | DmaArenaError::UseAfterRetire
            | DmaArenaError::WrongArena => Error::PermissionDenied,
            _ => Error::InvalidArgument,
        })?)?;
    lease.registration_state = RegistrationCustodyStateV2::Attempted;
    let capability = match invoke(&lease.caps, lease.iommu_binding) {
        Ok(capability) => capability,
        Err(Error::IOError) => {
            lease.registration_state = RegistrationCustodyStateV2::Unknown;
            return Err(Error::IOError);
        }
        Err(error) => {
            lease.registration_state = RegistrationCustodyStateV2::Unregistered;
            return Err(error);
        }
    };
    lease.commit_registered_infallible();
    Ok(DmaRegistration {
        capability,
        phys_pfn,
        page_count,
        lease,
    })
}

fn validate_page_caps(page_caps: &[Capability]) -> Result<(u64, u64)> {
    let Some(first) = page_caps.first().copied() else {
        return Err(Error::InvalidArgument);
    };
    let required = Rights::R | Rights::W | Rights::M | Rights::D;
    let first_res = ResId(first.res_id);
    if first_res.ty() != 0 {
        return Err(Error::InvalidArgument);
    }
    if !Rights::from_bits_truncate(first.rights).contains(required) {
        return Err(Error::PermissionDenied);
    }
    let phys_pfn = u64::from(first_res.payload());
    for (offset, page_cap) in page_caps.iter().copied().enumerate() {
        let res = ResId(page_cap.res_id);
        let expected = phys_pfn
            .checked_add(u64::try_from(offset).map_err(|_| Error::InvalidArgument)?)
            .ok_or(Error::InvalidArgument)?;
        if res.ty() != 0 || u64::from(res.payload()) != expected {
            return Err(Error::InvalidArgument);
        }
        if !Rights::from_bits_truncate(page_cap.rights).contains(required) {
            return Err(Error::PermissionDenied);
        }
    }
    let page_count = u64::try_from(page_caps.len()).map_err(|_| Error::InvalidArgument)?;
    Ok((phys_pfn, page_count))
}

pub struct DmaRegion {
    id: u32,
    phys_pfn: u64,
    page_count: u64,
    capability: Capability,
    _registration: DmaRegistration,
}

impl DmaRegion {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn phys_pfn(&self) -> u64 {
        self.phys_pfn
    }

    pub fn page_count(&self) -> u64 {
        self.page_count
    }

    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    #[inline]
    pub fn size_bytes(&self) -> u64 {
        self.page_count.checked_mul(4096).unwrap_or(0)
    }

    pub fn contains_pfn(&self, pfn: u64) -> bool {
        let start = self.phys_pfn;
        let Some(end) = start.checked_add(self.page_count) else {
            return false;
        };
        pfn >= start && pfn < end
    }
}

/// `SYS_EXO_REGISTER_DMA_V2` を利用して DMA Capability を確保・管理するマネージャ。
pub struct DmaManager {
    regions: Vec<DmaRegion>,
    next_id: u32,
}

#[cfg(test)]
type MockRegisterDmaFn = fn(&[Capability]) -> Result<Capability>;

#[cfg(test)]
static MOCK_REGISTER_DMA: std::sync::Mutex<Option<MockRegisterDmaFn>> =
    std::sync::Mutex::new(Some(|_| Ok(Capability::default())));

#[cfg(test)]
type MockRevokeDmaFn = fn(&Capability) -> Result<()>;

#[cfg(test)]
static MOCK_REVOKE_DMA: std::sync::Mutex<Option<MockRevokeDmaFn>> =
    std::sync::Mutex::new(Some(|_| Ok(())));

#[cfg(test)]
pub fn set_mock_register_dma(mock: Option<MockRegisterDmaFn>) {
    *MOCK_REGISTER_DMA.lock().unwrap() = mock;
}

#[cfg(test)]
fn revoke_registered_dma_cap(capability: &Capability) -> Result<()> {
    if let Some(mock) = *MOCK_REVOKE_DMA.lock().unwrap() {
        mock(capability)
    } else {
        crate::revoke_self_cap_exact(capability)
    }
}

#[cfg(not(test))]
fn revoke_registered_dma_cap(capability: &Capability) -> Result<()> {
    crate::revoke_self_cap_exact(capability)
}

/// A read-only IOMMU mapping of an existing shared-memory run. The GPU
/// driver retains this value until DETACH_BACKING completes or reset retires it.
pub struct SharedDmaReadLease(abi::iommu_control::SharedDmaReadReply);

impl SharedDmaReadLease {
    pub fn lend(binding: Capability, address: usize, bytes: usize) -> Result<Self> {
        let request = abi::iommu_control::SharedDmaReadRequest {
            binding,
            address: address as u64,
            bytes: bytes as u64,
        };
        let mut reply = abi::iommu_control::SharedDmaReadReply::default();
        let rc = unsafe {
            crate::raw_syscall3(
                abi::syscall::SYS_EXO_LEND_SHARED_DMA_READ_V1,
                core::ptr::addr_of!(request) as usize,
                core::ptr::addr_of_mut!(reply) as usize,
                0,
            )
        };
        crate::classify_dma_registration_result_v2(rc)?;
        if reply.mapping_generation == 0
            || reply.bytes == 0
            || reply.bytes > bytes as u64
            || reply.iova.checked_add(reply.bytes).is_none()
            || reply.lease.rights != Rights::S.bits()
            || reply.lease.mac == 0
        {
            return Err(Error::IOError);
        }
        Ok(Self(reply))
    }
    pub fn mapping_generation(&self) -> u64 {
        self.0.mapping_generation
    }
    pub fn iova(&self) -> u64 {
        self.0.iova
    }
    pub fn bytes(&self) -> u64 {
        self.0.bytes
    }
    pub fn close(&mut self) -> Result<()> {
        if self.0.lease.mac != 0 {
            crate::revoke_self_cap_exact(&self.0.lease)?;
            self.0.lease = Capability::default();
        }
        Ok(())
    }
}

impl DmaManager {
    pub const fn new() -> Self {
        Self {
            regions: Vec::new(),
            next_id: 1,
        }
    }

    /// Register one exact, contiguous run of caller-owned page capabilities.
    ///
    /// PFN and length are derived from the authenticated type-0 capability
    /// inventory; callers cannot substitute a raw physical range.
    /// Shape errors are `InvalidArgument`; missing DMA authority is
    /// `PermissionDenied`, preserving the distinction before the syscall.
    pub fn register_region(&mut self, lease: DmaCapabilityLease) -> Result<&DmaRegion> {
        let _ = lease.page_caps().map_err(|_| Error::PermissionDenied)?;
        let next_id = self.next_id.checked_add(1).ok_or(Error::IOError)?;
        let insert_index = self.regions.len();
        self.regions
            .try_reserve_exact(1)
            .map_err(|_| Error::IOError)?;
        let registration = register_dma_lease(lease)?;
        let id = self.next_id;
        self.next_id = next_id;
        self.regions.push(DmaRegion {
            id,
            phys_pfn: registration.phys_pfn(),
            page_count: registration.page_count(),
            capability: registration.capability(),
            _registration: registration,
        });
        // Capacity and insertion index were fixed before the syscall; push is
        // therefore allocation-free and this index is present by construction.
        Ok(unsafe { self.regions.get_unchecked(insert_index) })
    }

    pub fn get(&self, id: u32) -> Option<&DmaRegion> {
        self.regions.iter().find(|r| r.id == id)
    }

    pub fn regions(&self) -> &[DmaRegion] {
        &self.regions
    }

    pub fn registration_page_caps(&self, id: u32) -> Option<&[Capability]> {
        self.get(id).map(|region| region._registration.page_caps())
    }

    /// Revoke one exact kernel DMA registration and return its role lease.
    ///
    /// Failure preserves the region and its capability under this manager's
    /// custody. Success means the kernel completed exact unmap/row removal;
    /// only then is the local region removed and the role made leasable again.
    pub fn unregister_region(&mut self, id: u32) -> Result<()> {
        let index = self
            .regions
            .iter()
            .position(|region| region.id == id)
            .ok_or(Error::NotFound)?;
        let close_slot = self.regions[index]
            ._registration
            .prepare_exact_close()
            .map_err(|_| Error::PermissionDenied)?;
        let capability = self.regions[index].capability;
        revoke_registered_dma_cap(&capability)?;

        // The index was fixed under exclusive &mut self before revoke. Remove
        // without allocation or a post-syscall bounds panic.
        let mut region = unsafe { self.remove_region_infallible(index) };
        region
            ._registration
            .complete_exact_close_infallible(close_slot);
        Ok(())
    }

    unsafe fn remove_region_infallible(&mut self, index: usize) -> DmaRegion {
        unsafe {
            let len = self.regions.len();
            let base = self.regions.as_mut_ptr();
            let removed = base.add(index).read();
            core::ptr::copy(base.add(index + 1), base.add(index), len - index - 1);
            self.regions.set_len(len - 1);
            removed
        }
    }
}

impl Default for DmaManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_cap(pfn: u32, rights: Rights) -> Capability {
        Capability {
            res_id: ResId::make(0, pfn).0,
            rights: rights.bits(),
            mac: u64::from(pfn).saturating_add(1),
        }
    }

    fn provenance() -> BootDmaPoolProvenanceV1 {
        BootDmaPoolProvenanceV1 {
            record_identity: Digest256::from_bytes([7; 32]),
            canonical_digest: Digest256::from_bytes([8; 32]),
            grantor_pid: abi::bootinfo::BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1,
        }
    }

    fn grant(owner_pid: u32, offset: u32, count: u32) -> abi::bootinfo::BootDmaPoolGrantV1 {
        abi::bootinfo::BootDmaPoolGrantV1 {
            owner_pid,
            generation: abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1,
            offset,
            count,
            ..Default::default()
        }
    }

    #[test]
    fn register_region_derives_exact_range_from_page_caps() {
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let pages = [page_cap(0x200, required), page_cap(0x201, required)];
        let mut manager = DmaManager::new();
        let lease = lease_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        let region = manager.register_region(lease).expect("typed DMA region");
        assert_eq!(region.phys_pfn, 0x200);
        assert_eq!(region.page_count, 2);
    }

    #[test]
    fn iommu_binding_selector_is_explicit_and_cannot_be_reselected() {
        let pages = [page_cap(
            0x200,
            Rights::R | Rights::W | Rights::M | Rights::D,
        )];
        let selector = Capability {
            res_id: 0xf0000001,
            rights: abi::iommu_control::RIGHTS,
            mac: 1,
        };
        let lease = lease_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        assert!(lease.iommu_binding.is_none());
        let lease = lease.with_iommu_binding(selector).unwrap();
        assert_eq!(lease.iommu_binding, Some(selector));
        assert_eq!(
            lease.with_iommu_binding(selector).err(),
            Some(Error::PermissionDenied)
        );
        let lease = lease_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        assert_eq!(
            lease.with_iommu_binding(Capability::default()).err(),
            Some(Error::PermissionDenied)
        );
    }

    #[test]
    fn missing_iommu_binding_rejects_before_any_normal_registration_syscall() {
        let pages = [page_cap(
            0x200,
            Rights::R | Rights::W | Rights::M | Rights::D,
        )];
        assert_eq!(
            crate::register_dma_cap(&pages, None),
            Err(Error::PermissionDenied)
        );
    }

    #[test]
    fn register_region_rejects_empty_non_dma_and_noncontiguous_caps() {
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let mut manager = DmaManager::new();
        assert!(matches!(
            manager.register_region(lease_for_test(DmaCapabilityRoleV1::StorageQueue, &[])),
            Err(Error::InvalidArgument)
        ));
        assert!(matches!(
            manager.register_region(lease_for_test(
                DmaCapabilityRoleV1::StorageQueue,
                &[page_cap(0x300, Rights::R | Rights::W | Rights::M)],
            )),
            Err(Error::PermissionDenied)
        ));
        assert!(matches!(
            manager.register_region(lease_for_test(
                DmaCapabilityRoleV1::StorageQueue,
                &[page_cap(0x300, required), page_cap(0x302, required)],
            )),
            Err(Error::InvalidArgument)
        ));
        assert!(matches!(
            manager.register_region(lease_for_test(
                DmaCapabilityRoleV1::StorageQueue,
                &[Capability {
                    res_id: ResId::make(1, 0x300).0,
                    rights: required.bits(),
                    mac: 1,
                }],
            )),
            Err(Error::InvalidArgument)
        ));
    }

    #[test]
    fn register_region_ids_exhaust_without_wrapping() {
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let pages = [page_cap(0x400, required)];
        let mut manager = DmaManager {
            regions: Vec::new(),
            next_id: u32::MAX,
        };
        let lease = lease_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        assert!(matches!(
            manager.register_region(lease),
            Err(Error::IOError)
        ));
        assert_eq!(manager.next_id, u32::MAX);
        assert!(manager.regions().is_empty());
    }

    #[test]
    fn registration_custody_blocks_release_and_reuse() {
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let pages = [page_cap(0x500, required), page_cap(0x501, required)];
        let arena = arena_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        let lease = arena
            .lease(DmaCapabilityRoleV1::StorageQueue)
            .expect("initial lease");
        let mut manager = DmaManager::new();
        let _region_id = manager.register_region(lease).expect("registration").id;
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::StorageQueue),
            Err(DmaArenaError::AlreadyLeased)
        ));
        drop(manager);
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::StorageQueue),
            Err(DmaArenaError::UseAfterRetire)
        ));
    }

    #[test]
    fn registration_unknown_effect_excludes_local_role_reuse() {
        let pages = [page_cap(
            0x520,
            Rights::R | Rights::W | Rights::M | Rights::D,
        )];
        let arena = arena_for_test(DmaCapabilityRoleV1::InputVring, &pages);
        let lease = arena.lease(DmaCapabilityRoleV1::InputVring).unwrap();
        assert!(matches!(
            register_dma_lease_with(lease, |_, _| {
                assert!(arena.inner.try_lock().is_some());
                Err(Error::IOError)
            }),
            Err(Error::IOError)
        ));
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::UseAfterRetire)
        ));
    }

    #[test]
    fn registration_unknown_unwind_excludes_local_role_reuse() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let pages = [page_cap(
            0x530,
            Rights::R | Rights::W | Rights::M | Rights::D,
        )];
        let arena = arena_for_test(DmaCapabilityRoleV1::InputVring, &pages);
        let lease = arena.lease(DmaCapabilityRoleV1::InputVring).unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| register_dma_lease_with(
                lease,
                |_, _| panic!("registration entered, result unavailable")
            )))
            .is_err()
        );
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::UseAfterRetire)
        ));
    }

    #[test]
    fn registration_known_rejection_returns_exact_role_without_quarantine() {
        for error in [
            Error::InvalidArgument,
            Error::PermissionDenied,
            Error::WouldBlock,
        ] {
            let pages = [page_cap(
                0x540,
                Rights::R | Rights::W | Rights::M | Rights::D,
            )];
            let arena = arena_for_test(DmaCapabilityRoleV1::InputVring, &pages);
            let lease = arena.lease(DmaCapabilityRoleV1::InputVring).unwrap();
            assert!(
                matches!(register_dma_lease_with(lease, |_, _| Err(error)), Err(actual) if actual == error)
            );
            assert!(arena.lease(DmaCapabilityRoleV1::InputVring).is_ok());
        }
    }

    fn input_split_arena() -> DmaCapabilityArena {
        let pages: Vec<_> = (0..INPUT_VRING_PAGES_V1)
            .map(|i| {
                page_cap(
                    0x620 + i as u32,
                    Rights::R | Rights::W | Rights::M | Rights::D,
                )
            })
            .collect();
        arena_for_test(DmaCapabilityRoleV1::InputVring, &pages)
    }

    #[test]
    fn input_split_is_disjoint_and_both_known_returns_fence_parent_reuse() {
        let arena = input_split_arena();
        let [mut first, mut second] = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .unwrap()
            .split_input_queues()
            .unwrap();
        assert_eq!(first.page_caps().unwrap().len(), 4);
        assert_eq!(second.page_caps().unwrap().len(), 4);
        let first_res = first.caps[0].res_id;
        let second_res = second.caps[0].res_id;
        assert_eq!(first_res, 0x620);
        assert_eq!(second_res, 0x624);
        assert!(
            first
                .caps
                .iter()
                .all(|p| !second.caps.iter().any(|q| p.res_id == q.res_id))
        );
        first.return_exact().unwrap();
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::AlreadyLeased)
        ));
        assert_eq!(second.page_caps().unwrap().len(), 4);
        second.return_exact().unwrap();
        assert_eq!(
            arena
                .lease(DmaCapabilityRoleV1::InputVring)
                .unwrap()
                .page_caps()
                .unwrap()
                .len(),
            8
        );
    }

    #[test]
    fn input_split_distinct_binding_registration_and_known_unmap_keep_exact_parts() {
        let arena = input_split_arena();
        let [first, second] = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .unwrap()
            .split_input_queues()
            .unwrap();
        let binding0 = Capability {
            res_id: 0xf000_0031,
            rights: 3,
            mac: 31,
        };
        let binding1 = Capability {
            res_id: 0xf000_0032,
            rights: 3,
            mac: 32,
        };
        let mut registration0 = register_dma_lease_with(
            first.with_iommu_binding(binding0).unwrap(),
            |caps, selector| {
                assert_eq!(selector, Some(binding0));
                assert_eq!(caps.len(), 4);
                let res = caps[0].res_id;
                assert_eq!(res, 0x620);
                Ok(Capability::default())
            },
        )
        .unwrap();
        let mut registration1 = register_dma_lease_with(
            second.with_iommu_binding(binding1).unwrap(),
            |caps, selector| {
                assert_eq!(selector, Some(binding1));
                assert_eq!(caps.len(), 4);
                let res = caps[0].res_id;
                assert_eq!(res, 0x624);
                Ok(Capability::default())
            },
        )
        .unwrap();
        let slot0 = registration0.prepare_exact_close().unwrap();
        registration0.complete_exact_close_infallible(slot0);
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::AlreadyLeased)
        ));
        let slot1 = registration1.prepare_exact_close().unwrap();
        registration1.complete_exact_close_infallible(slot1);
        assert!(arena.lease(DmaCapabilityRoleV1::InputVring).is_ok());
    }

    #[test]
    fn input_split_unknown_quarantines_parent_but_known_sibling_can_close() {
        let arena = input_split_arena();
        let [first, second] = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .unwrap()
            .split_input_queues()
            .unwrap();
        let mut registered =
            register_dma_lease_with(second, |_, _| Ok(Capability::default())).unwrap();
        assert!(matches!(
            register_dma_lease_with(first, |_, _| Err(Error::IOError)),
            Err(Error::IOError)
        ));
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::UseAfterRetire)
        ));
        let slot = registered.prepare_exact_close().unwrap();
        registered.complete_exact_close_infallible(slot);
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::UseAfterRetire)
        ));
        let inner = arena.inner.lock();
        assert_eq!(inner.roles[0].active_parts, 1);
        assert_eq!(inner.roles[0].quarantined_parts, 1);
    }

    #[test]
    fn input_split_known_rejection_and_unused_sibling_return_parent_once() {
        let arena = input_split_arena();
        let [first, second] = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .unwrap()
            .split_input_queues()
            .unwrap();
        assert!(matches!(
            register_dma_lease_with(first, |_, _| Err(Error::PermissionDenied)),
            Err(Error::PermissionDenied)
        ));
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::AlreadyLeased)
        ));
        drop(second);
        let mut replacement = arena.lease(DmaCapabilityRoleV1::InputVring).unwrap();
        replacement.return_exact().unwrap();
        assert_eq!(replacement.return_exact(), Err(DmaArenaError::DoubleReturn));
    }

    #[test]
    fn input_split_rejects_second_split_wrong_role_and_short_inventory() {
        let arena = input_split_arena();
        let [first, second] = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .unwrap()
            .split_input_queues()
            .unwrap();
        assert!(first.split_input_queues().is_err());
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::InputVring),
            Err(DmaArenaError::AlreadyLeased)
        ));
        drop(second);
        assert!(arena.lease(DmaCapabilityRoleV1::InputVring).is_ok());
        let pages = [page_cap(
            0x630,
            Rights::R | Rights::W | Rights::M | Rights::D,
        )];
        for role in [
            DmaCapabilityRoleV1::InputVring,
            DmaCapabilityRoleV1::StorageQueue,
        ] {
            let arena = arena_for_test(role, &pages);
            assert!(arena.lease(role).unwrap().split_input_queues().is_err());
            assert!(arena.lease(role).is_ok());
        }
    }

    #[test]
    fn unregister_failure_preserves_custody_and_success_returns_role() {
        fn revoke_fails(_: &Capability) -> Result<()> {
            Err(Error::IOError)
        }

        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let pages = [page_cap(0x580, required), page_cap(0x581, required)];
        let arena = arena_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        let lease = arena
            .lease(DmaCapabilityRoleV1::StorageQueue)
            .expect("initial lease");
        let mut manager = DmaManager::new();
        let region_id = manager.register_region(lease).expect("registration").id;

        *MOCK_REVOKE_DMA.lock().unwrap() = Some(revoke_fails);
        assert!(matches!(
            manager.unregister_region(region_id),
            Err(Error::IOError)
        ));
        assert_eq!(manager.regions().len(), 1);
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::StorageQueue),
            Err(DmaArenaError::AlreadyLeased)
        ));

        *MOCK_REVOKE_DMA.lock().unwrap() = Some(|_| Ok(()));
        manager
            .unregister_region(region_id)
            .expect("exact revoke succeeds");
        assert!(manager.regions().is_empty());
        assert!(arena.lease(DmaCapabilityRoleV1::StorageQueue).is_ok());
    }

    #[test]
    fn explicit_return_rejects_double_return_and_use_after_retire() {
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let pages = [page_cap(0x600, required)];
        let mut lease = lease_for_test(DmaCapabilityRoleV1::StorageQueue, &pages);
        lease.return_exact().expect("first exact return");
        assert!(matches!(
            lease.return_exact(),
            Err(DmaArenaError::DoubleReturn)
        ));
        assert!(matches!(
            lease.page_caps(),
            Err(DmaArenaError::UseAfterRetire)
        ));
    }

    #[test]
    fn display_partition_is_role_exact_and_lease_order_independent() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let caps: Vec<_> = (0..DISPLAY_DMA_POOL_PAGES_V1)
            .map(|offset| page_cap(0x700 + offset as u32, rights))
            .collect();
        let entries = [grant(
            crate::spawn_policy::DISPLAYOS_PID,
            0,
            DISPLAY_DMA_POOL_PAGES_V1 as u32,
        )];
        let arena = DmaCapabilityArena::from_grant_view(
            BootDmaPoolGrantsView {
                provenance: provenance(),
                entries: &entries,
                caps: &caps,
            },
            ResId::make(0, 0x900).0,
            2,
            crate::spawn_policy::DISPLAYOS_PID,
        )
        .expect("display arena");

        let input = arena
            .lease(DmaCapabilityRoleV1::InputVring)
            .expect("input role first");
        assert_eq!(
            input.page_caps().expect("input caps").len(),
            INPUT_VRING_PAGES_V1
        );
        assert_eq!(
            ResId(input.page_caps().expect("input caps")[0].res_id).payload(),
            0x702
        );
        let storage = arena
            .lease(DmaCapabilityRoleV1::DisplayStorageVring)
            .expect("storage role second; no old GPU boot role exists");
        assert_eq!(
            storage.page_caps().unwrap().len(),
            DISPLAY_STORAGE_VRING_PAGES_V1
        );
        assert_eq!(
            ResId(storage.page_caps().unwrap()[0].res_id).payload(),
            0x70a
        );
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::GpuDeviceBacking),
            Err(DmaArenaError::MissingRole)
        ));
    }

    #[test]
    fn caller_pid_filter_excludes_foreign_role_grants() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let caps: Vec<_> = (0..NETWORK_VRING_PAGES_V1)
            .map(|offset| page_cap(0x800 + offset as u32, rights))
            .collect();
        let entries = [grant(
            crate::spawn_policy::NETWORKOS_PID,
            0,
            NETWORK_VRING_PAGES_V1 as u32,
        )];
        let arena = DmaCapabilityArena::from_grant_view(
            BootDmaPoolGrantsView {
                provenance: provenance(),
                entries: &entries,
                caps: &caps,
            },
            0,
            0,
            crate::spawn_policy::DISPLAYOS_PID,
        )
        .expect("foreign grants are ignored");
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::NetworkVring),
            Err(DmaArenaError::MissingRole)
        ));
        assert_ne!(
            expected_role_owner(DmaCapabilityRoleV1::NetworkVring),
            crate::spawn_policy::DISPLAYOS_PID
        );
    }

    #[test]
    fn storage_queue_grant_is_exactly_four_pages() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let caps: Vec<_> = (0..STORAGE_QUEUE_PAGES_V1)
            .map(|offset| page_cap(0xa00 + offset as u32, rights))
            .collect();
        let entries = [grant(
            crate::spawn_policy::STORAGEOS_PID,
            0,
            STORAGE_QUEUE_PAGES_V1 as u32,
        )];
        let arena = DmaCapabilityArena::from_grant_view(
            BootDmaPoolGrantsView {
                provenance: provenance(),
                entries: &entries,
                caps: &caps,
            },
            0,
            0,
            crate::spawn_policy::STORAGEOS_PID,
        )
        .expect("exact StorageQueue arena");
        let lease = arena
            .lease(DmaCapabilityRoleV1::StorageQueue)
            .expect("exact StorageQueue lease");
        assert_eq!(lease.page_caps().expect("queue caps").len(), 4);
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::StorageBuildQueue),
            Err(DmaArenaError::MissingRole)
        ));

        let oversized_caps: Vec<_> = (0..STORAGE_BUILD_QUEUE_PAGES_V1)
            .map(|offset| page_cap(0xb00 + offset as u32, rights))
            .collect();
        let oversized_entries = [grant(
            crate::spawn_policy::STORAGEOS_PID,
            0,
            STORAGE_BUILD_QUEUE_PAGES_V1 as u32,
        )];
        assert!(matches!(
            DmaCapabilityArena::from_grant_view(
                BootDmaPoolGrantsView {
                    provenance: provenance(),
                    entries: &oversized_entries,
                    caps: &oversized_caps,
                },
                0,
                0,
                crate::spawn_policy::STORAGEOS_PID,
            ),
            Err(DmaArenaError::InvalidPartition)
        ));
    }

    #[test]
    fn exact_boot_framebuffer_remains_cpu_data_without_any_gpu_dma_role() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let caps = [page_cap(0x900, rights), page_cap(0x901, rights)];
        let entries = [grant(crate::spawn_policy::DISPLAYOS_PID, 0, 2)];
        let arena = DmaCapabilityArena::from_grant_view(
            BootDmaPoolGrantsView {
                provenance: provenance(),
                entries: &entries,
                caps: &caps,
            },
            caps[0].res_id,
            2,
            crate::spawn_policy::DISPLAYOS_PID,
        )
        .unwrap();
        assert!(arena.inner.lock().roles.is_empty());
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::GpuDeviceBacking),
            Err(DmaArenaError::MissingRole)
        ));
    }

    #[test]
    fn framebuffer_prefix_alias_cannot_issue_owned_gpu_backing() {
        let rights = Rights::R | Rights::W | Rights::M | Rights::D;
        let caps: Vec<_> = (0..DISPLAY_DMA_POOL_PAGES_V1)
            .map(|offset| page_cap(0x900 + offset as u32, rights))
            .collect();
        let entries = [grant(
            crate::spawn_policy::DISPLAYOS_PID,
            0,
            DISPLAY_DMA_POOL_PAGES_V1 as u32,
        )];
        let arena = DmaCapabilityArena::from_grant_view(
            BootDmaPoolGrantsView {
                provenance: provenance(),
                entries: &entries,
                caps: &caps,
            },
            caps[0].res_id,
            2,
            crate::spawn_policy::DISPLAYOS_PID,
        )
        .expect("display pool is not a framebuffer prefix match");
        assert!(matches!(
            arena.lease(DmaCapabilityRoleV1::GpuDeviceBacking),
            Err(DmaArenaError::MissingRole)
        ));
        assert!(arena.lease(DmaCapabilityRoleV1::InputVring).is_ok());
    }
}

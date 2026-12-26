#![allow(unsafe_code)]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;
use spin::Mutex;

use crate::serial::{serial_println, serial_write_line};
use abi::bootinfo::{
    BOOT_DMA_POOL_GRANT_SCHEMA_V1, BOOTINFO_ALIGN, BOOTREC_CAP_ARRAY, BOOTREC_DMA_POOL_GRANTS,
    BOOTREC_FB, BOOTREC_INPUT_CAPS, BOOTREC_LOG_RING_CAPS, BOOTREC_MEM_TOTAL, BOOTREC_MOUNT_TABLE,
    BOOTREC_NET_CAPS, BOOTREC_ROOTFS, BOOTREC_SPAWN_RING_CAPS, BOOTREC_STORAGE_CAPS,
    BOOTREC_TELEMETRY_RING_CAPS, BOOTREC_VERSION_V1, BOOTREC_VIRTIO, BootCapRangeV1,
    BootDmaPoolGrantV1, BootDmaPoolGrantsHeaderV1, BootFbInfo, BootMountRecordV1,
    BootMountTableHeaderV1, BootRecordHeader, BootRecordIter, BootRootFsV1, BootSpawnRingCapsV1,
    ExoAbiHeaderV1, align_up, boot_dma_capability_digest, boot_dma_grant_id,
    boot_dma_pool_canonical_digest, boot_dma_pool_record_identity,
};
use abi::virtio::{BootVirtioDevice, BootVirtioHeader, BootVirtioPciConfig};
use ioos::proc::InitialImageBootInfoV1;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::Capability;
#[cfg(test)]
use libos_common::cap::Rights;
#[cfg(test)]
use libos_common::resid::ResId;
use sha2::{Digest, Sha256};

const BOOTINFO_BLOCK_BYTES: usize = 0x20_0000;

mod capability_delivery;
mod native_resources;

// Published by the root only after its shared-data allocations and exact
// claim observations are complete. Both recipients receive those same pages.
static HOME_PAGE_GRANTS: spin::Mutex<Option<[Capability; 2]>> = spin::Mutex::new(None);

pub(crate) fn home_page_grants() -> Option<[Capability; 2]> {
    *HOME_PAGE_GRANTS.lock()
}

// The package store read window (`abi::storage::store_pages`): the pages after
// the two /home pages of the same record, published with them. Only
// LinuxCompat is granted them (not the path_ref spawn path).
static STORE_PAGE_GRANTS: spin::Mutex<Option<Vec<Capability>>> = spin::Mutex::new(None);

pub(crate) fn store_page_grants() -> Option<Vec<Capability>> {
    STORE_PAGE_GRANTS.lock().clone()
}

pub(crate) mod network_admission;
pub(crate) use capability_delivery::BootInfoGrantPlanV1;
pub use capability_delivery::PreparedBootInfoV1;
#[cfg(test)]
pub(crate) use native_resources::tests::cpu_display_native_plan_fixture;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootInfoLiteRoleV1 {
    Display,
    CpuDisplay,
    Storage,
    Network,
    Diagnostics,
}

/// Exact recipient identity for one BootInfo projection.
///
/// The full PID is retained instead of its reusable slot so a dynamic PID from
/// an earlier generation can never authorize a later process.  Fixed service
/// roles additionally require their canonical reserved PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfoLiteTargetV1 {
    role: BootInfoLiteRoleV1,
    target_pid: u32,
}

// Kept as the module import name used by the spawn server; it is an exact
// target identity now, not the former shared Service/Minimal selector.
pub type BootInfoLiteKind = BootInfoLiteTargetV1;

impl BootInfoLiteTargetV1 {
    pub const fn display(target_pid: u32) -> Self {
        Self {
            role: BootInfoLiteRoleV1::Display,
            target_pid,
        }
    }

    /// CPU data/bus service, selected only by the sealed diagnostic factory.
    /// This never denotes an activated input or graphics resource recipient.
    pub(crate) const fn cpu_display(target_pid: u32) -> Self {
        Self {
            role: BootInfoLiteRoleV1::CpuDisplay,
            target_pid,
        }
    }

    pub(crate) const fn requires_input_activation(self) -> bool {
        matches!(self.role, BootInfoLiteRoleV1::Display)
    }

    pub(crate) const fn requires_storage_activation(self) -> bool {
        matches!(self.role, BootInfoLiteRoleV1::Storage)
    }
    pub(crate) const fn is_network_role(self) -> bool {
        matches!(self.role, BootInfoLiteRoleV1::Network)
    }

    pub(crate) const fn cpu_only(self) -> bool {
        matches!(self.role, BootInfoLiteRoleV1::CpuDisplay)
    }

    pub const fn storage(target_pid: u32) -> Self {
        Self {
            role: BootInfoLiteRoleV1::Storage,
            target_pid,
        }
    }

    pub const fn network(target_pid: u32) -> Self {
        Self {
            role: BootInfoLiteRoleV1::Network,
            target_pid,
        }
    }

    pub const fn diagnostics(target_pid: u32) -> Self {
        Self {
            role: BootInfoLiteRoleV1::Diagnostics,
            target_pid,
        }
    }

    const fn is_valid(self) -> bool {
        match self.role {
            BootInfoLiteRoleV1::Display | BootInfoLiteRoleV1::CpuDisplay => {
                self.target_pid == libos_common::spawn_policy::DISPLAYOS_PID
            }
            BootInfoLiteRoleV1::Storage => {
                self.target_pid == libos_common::spawn_policy::STORAGEOS_PID
            }
            BootInfoLiteRoleV1::Network => {
                self.target_pid == libos_common::spawn_policy::NETWORKOS_PID
            }
            BootInfoLiteRoleV1::Diagnostics => {
                self.target_pid == libos_common::spawn_policy::DIAGNOSTICSOS_PID
            }
        }
    }
}

pub struct BootInfoRootFs<'a> {
    pub kind: u32,
    pub flags: u32,
    pub source: &'a str,
    pub options: &'a str,
}

pub struct BootInfoMount<'a> {
    pub kind: u32,
    pub flags: u32,
    pub source: &'a str,
    pub target: &'a str,
    pub fstype: &'a str,
    pub options: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoLiteError {
    NotFound,
    BadLayout,
    PreparationInProgress,
    AlreadyInitialized,
}

struct BootInfoLiteState {
    bytes: Vec<u8>,
    sig: BootInfoLiteSignature,
}

struct BootInfoLiteProjectionV1 {
    target: BootInfoLiteTargetV1,
    state: BootInfoLiteState,
    delivery: capability_delivery::DeliveryLedger,
    readonly_sources: Vec<capability_delivery::ReadOnlySourceV1>,
}

struct BootInfoLiteBundle {
    exact_service_projections: Vec<BootInfoLiteProjectionV1>,
    minimal_template: BootInfoLiteState,
    native_resources: Option<Arc<native_resources::NativeResources>>,
}

// Admission precedes preparation: future RAM effects must not run twice or
// replace a snapshot already consumed by an initial-image request. A failed
// preparation is sticky for this process generation, including an unwind
// which leaves Preparing behind. There is no production reset entry point.
enum BootInfoLitePublicationV1 {
    Empty,
    Preparing,
    PreparingNative {
        _custody: Arc<native_resources::NativeResources>,
    },
    Ready(BootInfoLiteBundle),
    Failed(BootInfoLiteError),
    FailedNative {
        error: BootInfoLiteError,
        _custody: Arc<native_resources::NativeResources>,
    },
}

impl BootInfoLitePublicationV1 {
    fn ready(&self) -> libos_common::Result<&BootInfoLiteBundle> {
        match self {
            Self::Ready(bundle) => Ok(bundle),
            Self::Empty => Err(libos_common::Error::NotFound),
            Self::Preparing | Self::PreparingNative { .. } => Err(libos_common::Error::WouldBlock),
            Self::Failed(_) | Self::FailedNative { .. } => Err(libos_common::Error::IOError),
        }
    }
}

static BOOTINFO_LITE: Mutex<BootInfoLitePublicationV1> =
    Mutex::new(BootInfoLitePublicationV1::Empty);

#[derive(Clone, Copy)]
struct BootInfoLiteSignature {
    digest: [u8; 32],
    bytes: u32,
}

fn compute_signature(bytes: &[u8]) -> Option<BootInfoLiteSignature> {
    let mut digest = [0u8; 32];
    let hash = Sha256::digest(bytes);
    digest.copy_from_slice(hash.as_slice());
    let bytes = u32::try_from(bytes.len()).ok()?;
    Some(BootInfoLiteSignature { digest, bytes })
}

fn signature_prefix(sig: &BootInfoLiteSignature) -> u64 {
    u64::from_le_bytes([
        sig.digest[0],
        sig.digest[1],
        sig.digest[2],
        sig.digest[3],
        sig.digest[4],
        sig.digest[5],
        sig.digest[6],
        sig.digest[7],
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosticsRingRejectionV1 {
    TelemetryMissing,
    LogMissing,
    TelemetryInvalid,
    LogInvalid,
    RingsOverlap,
}

impl DiagnosticsRingRejectionV1 {
    fn error(self) -> libos_common::Error {
        match self {
            Self::TelemetryMissing | Self::LogMissing => libos_common::Error::NotFound,
            _ => libos_common::Error::InvalidArgument,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosticsBootstrapRejectionV1 {
    pub(crate) target_pid: u32,
    pub(crate) projection_digest: [u8; 32],
    pub(crate) reason: DiagnosticsRingRejectionV1,
}

/// Observe the immutable creation projection without claiming, mapping, granting,
/// or consuming its delivery ledger. Cache/identity failures are not a known
/// target rejection: the native driver must retain its global fail-closed path.
pub(crate) fn preflight_diagnostics_bootstrap(
    target: BootInfoLiteTargetV1,
) -> Result<Option<DiagnosticsBootstrapRejectionV1>, BootInfoLiteError> {
    preflight_diagnostics_bootstrap_from(&BOOTINFO_LITE, target)
}

fn preflight_diagnostics_bootstrap_from(
    publication: &Mutex<BootInfoLitePublicationV1>,
    target: BootInfoLiteTargetV1,
) -> Result<Option<DiagnosticsBootstrapRejectionV1>, BootInfoLiteError> {
    if !target.is_valid() {
        return Err(BootInfoLiteError::BadLayout);
    }
    if target.role != BootInfoLiteRoleV1::Diagnostics {
        return Ok(None);
    }
    let guard = publication.lock();
    let bundle = guard.ready().map_err(|_| BootInfoLiteError::NotFound)?;
    let projection = bundle
        .exact_service_projections
        .iter()
        .find(|projection| projection.target == target)
        .ok_or(BootInfoLiteError::NotFound)?;
    if !capability_delivery::is_available(&projection.delivery) {
        return Err(BootInfoLiteError::BadLayout);
    }
    let signature =
        compute_signature(&projection.state.bytes).ok_or(BootInfoLiteError::BadLayout)?;
    if signature.bytes != projection.state.sig.bytes
        || signature.digest != projection.state.sig.digest
    {
        return Err(BootInfoLiteError::BadLayout);
    }
    Ok(
        diagnostics_ring_rejection(&projection.state.bytes)?.map(|reason| {
            DiagnosticsBootstrapRejectionV1 {
                target_pid: target.target_pid,
                projection_digest: signature.digest,
                reason,
            }
        }),
    )
}

/// Parse ABI-aligned wire offsets using owned unaligned reads only. A Vec's
/// backing address is never treated as an aligned BootInfo/Capability reference.
fn diagnostics_ring_rejection(
    bytes: &[u8],
) -> Result<Option<DiagnosticsRingRejectionV1>, BootInfoLiteError> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let records = &bytes[usize::from(header.header_len)..];
    let mut caps = &[][..];
    let mut telemetry = None;
    let mut log = None;
    for record in unsafe { BootRecordIter::new(records.as_ptr(), records.len()) } {
        match record.header.record_type {
            BOOTREC_CAP_ARRAY => caps = record.payload,
            BOOTREC_TELEMETRY_RING_CAPS | BOOTREC_LOG_RING_CAPS => {
                if record.payload.len() != size_of::<BootCapRangeV1>() {
                    return Err(BootInfoLiteError::BadLayout);
                }
                let range = unsafe {
                    core::ptr::read_unaligned(record.payload.as_ptr().cast::<BootCapRangeV1>())
                };
                if record.header.record_type == BOOTREC_TELEMETRY_RING_CAPS {
                    telemetry = Some(range);
                } else {
                    log = Some(range);
                }
            }
            _ => {}
        }
    }
    use DiagnosticsRingRejectionV1 as Rejection;
    let Some(telemetry) = telemetry else {
        return Ok(Some(Rejection::TelemetryMissing));
    };
    let Some(log) = log else {
        return Ok(Some(Rejection::LogMissing));
    };
    let telemetry_pages = libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT;
    let log_pages = libos_common::log_ring::LOG_RING_PAGE_COUNT;
    if (telemetry.count as usize) < telemetry_pages {
        return Ok(Some(Rejection::TelemetryMissing));
    }
    if (log.count as usize) < log_pages {
        return Ok(Some(Rejection::LogMissing));
    }
    let Some(telemetry_base) = diagnostics_ring_base(caps, telemetry, telemetry_pages, true) else {
        return Ok(Some(Rejection::TelemetryInvalid));
    };
    let Some(log_base) = diagnostics_ring_base(caps, log, log_pages, false) else {
        return Ok(Some(Rejection::LogInvalid));
    };
    let telemetry_end = u64::from(telemetry.offset) + u64::from(telemetry.count);
    let log_end = u64::from(log.offset) + u64::from(log.count);
    if (u64::from(telemetry.offset) < log_end && u64::from(log.offset) < telemetry_end)
        || (u64::from(telemetry_base) < u64::from(log_base) + log_pages as u64
            && u64::from(log_base) < u64::from(telemetry_base) + telemetry_pages as u64)
    {
        return Ok(Some(Rejection::RingsOverlap));
    }
    Ok(None)
}

fn diagnostics_ring_base(
    caps: &[u8],
    range: BootCapRangeV1,
    pages: usize,
    telemetry: bool,
) -> Option<u32> {
    use libos_common::cap::Rights;
    let cap_size = size_of::<Capability>();
    if caps.len() % cap_size != 0 {
        return None;
    }
    let start = usize::try_from(range.offset).ok()?;
    let end = start.checked_add(usize::try_from(range.count).ok()?)?;
    if end > caps.len() / cap_size || end.checked_sub(start)? < pages {
        return None;
    }
    let mut first = 0u32;
    for ordinal in 0..pages {
        let offset = start.checked_add(ordinal)?.checked_mul(cap_size)?;
        let cap =
            unsafe { core::ptr::read_unaligned(caps.as_ptr().add(offset).cast::<Capability>()) };
        let resource = libos_common::resid::ResId::new(cap.res_id);
        let rights = Rights::from_bits(cap.rights)?;
        if resource.ty() != 0 || resource.payload() == 0 || cap.mac == 0 {
            return None;
        }
        if telemetry {
            if cap.rights != libos_common::telemetry_ring::TELEMETRY_RING_RIGHTS_BITS {
                return None;
            }
        } else if !rights.contains(Rights::R | Rights::W | Rights::D) || rights.contains(Rights::M)
        {
            return None;
        }
        if ordinal == 0 {
            first = resource.payload();
        } else if resource.payload() != first.checked_add(ordinal as u32)? {
            return None;
        }
    }
    Some(first)
}

fn log_bootinfo_lite_error(stage: &'static str, err: BootInfoLiteError) -> BootInfoLiteError {
    serial_write_line(b"[ORCH][BOOT][CHK] lite-error");
    serial_println!("[ORCH][BOOT][FAIL] stage={} err={:?}", stage, err);
    err
}

pub fn init_from_bootinfo(boot_info: &BootInfo) -> Result<(), BootInfoLiteError> {
    init_for_targets(
        boot_info,
        &[
            BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID),
            BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID),
            BootInfoLiteTargetV1::network(libos_common::spawn_policy::NETWORKOS_PID),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ],
    )
}

/// Publish once for this process generation, after reserving preparation
/// admission. Failed, concurrent and repeated attempts cannot invoke another
/// producer or replace an existing snapshot.
pub fn init_for_targets(
    boot_info: &BootInfo,
    targets: &[BootInfoLiteTargetV1],
) -> Result<(), BootInfoLiteError> {
    publish_bootinfo_lite_once(&BOOTINFO_LITE, || {
        build_bootinfo_lite_bundle(boot_info, targets)
    })
}

pub(crate) fn init_native_for_targets(
    boot_info: &BootInfo,
    targets: &[BootInfoLiteTargetV1],
) -> Result<(), BootInfoLiteError> {
    let owner = kagiroi_rt::process::getpid().map_err(|_| BootInfoLiteError::BadLayout)?;
    let resources = native_resources::NativeResources::reserve_with_input_channels(
        boot_info,
        targets,
        owner,
        option_env!("KAGIROI_FB_MIN_W"),
        option_env!("KAGIROI_FB_MIN_H"),
        // The shared receiver's command pages are needed by the discovered
        // endpoints that participate in qualification.
        crate::iommu_bootstrap::endpoint_receiver_required(),
    )?;
    publish_bootinfo_lite_with_custody(&BOOTINFO_LITE, Some(Arc::clone(&resources)), || {
        resources.prepare()?;
        let source = resources.source()?;
        let mut bundle = build_bootinfo_lite_bundle(source.boot_info()?, targets)?;
        bundle.native_resources = Some(resources);
        Ok(bundle)
    })
}

pub(crate) fn native_resource_source()
-> Result<Arc<native_resources::NativeSource>, BootInfoLiteError> {
    let resources = {
        let guard = BOOTINFO_LITE.lock();
        let BootInfoLitePublicationV1::Ready(bundle) = &*guard else {
            return Err(BootInfoLiteError::NotFound);
        };
        Arc::clone(
            bundle
                .native_resources
                .as_ref()
                .ok_or(BootInfoLiteError::NotFound)?,
        )
    };
    resources.source()
}

/// The native owner retains the allocation and observed claim receipts in the
/// published resource bundle. No rights-pattern or reusable PID-slot discovery.
pub(crate) fn native_net_socket_slot_caps(slot: usize) -> libos_common::Result<[Capability; 4]> {
    let source = native_resource_source().map_err(|_| libos_common::Error::NotFound)?;
    let boot = source
        .boot_info()
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let channels = unsafe { boot.net_socket_channels() }
        .map_err(|_| libos_common::Error::InvalidArgument)?
        .ok_or(libos_common::Error::NotFound)?;
    channels
        .slot_caps(unsafe { boot.cap_array() }, slot)
        .ok_or(libos_common::Error::NotFound)
}

/// Retains the actual allocation batch, rather than only a copy of its words.
/// Root's escrow remains full; these operands are private to the Root reader.
pub(crate) struct NativeInputEvidenceLease {
    _resources: Arc<native_resources::NativeResources>,
    _source: Arc<native_resources::NativeSource>,
    pub(crate) pages: [Capability; 2],
    pub(crate) generation: u64,
    pub(crate) pages_digest: abi::proof::Digest256,
}

pub(crate) fn native_input_evidence_lease() -> Result<NativeInputEvidenceLease, BootInfoLiteError> {
    let resources = {
        let publication = BOOTINFO_LITE.lock();
        let BootInfoLitePublicationV1::Ready(bundle) = &*publication else {
            return Err(BootInfoLiteError::NotFound);
        };
        bundle
            .native_resources
            .as_ref()
            .cloned()
            .ok_or(BootInfoLiteError::NotFound)?
    };
    let source = resources.source()?;
    let (grant, selected) = unsafe {
        source.boot_info()?.input_evidence_caps(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            abi::input_evidence::CONTROLLER,
        )
    }
    .map_err(|_| BootInfoLiteError::BadLayout)?
    .ok_or(BootInfoLiteError::NotFound)?;
    let pages: [Capability; 2] = selected
        .get(4..6)
        .ok_or(BootInfoLiteError::BadLayout)?
        .try_into()
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    let pages_digest = libos_common::input_target_window::pages_digest(
        grant.source_owner,
        libos_common::spawn_policy::DISPLAYOS_PID,
        grant.generation,
        &pages,
    )
    .ok_or(BootInfoLiteError::BadLayout)?;
    Ok(NativeInputEvidenceLease {
        _resources: resources,
        _source: source,
        pages,
        generation: grant.generation,
        pages_digest,
    })
}

fn publish_bootinfo_lite_once(
    publication: &Mutex<BootInfoLitePublicationV1>,
    build: impl FnOnce() -> Result<BootInfoLiteBundle, BootInfoLiteError>,
) -> Result<(), BootInfoLiteError> {
    publish_bootinfo_lite_with_custody(publication, None, build)
}

fn publish_bootinfo_lite_with_custody(
    publication: &Mutex<BootInfoLitePublicationV1>,
    custody: Option<Arc<native_resources::NativeResources>>,
    build: impl FnOnce() -> Result<BootInfoLiteBundle, BootInfoLiteError>,
) -> Result<(), BootInfoLiteError> {
    {
        let mut guard = publication.lock();
        match &*guard {
            BootInfoLitePublicationV1::Empty => {
                *guard = match custody.as_ref() {
                    Some(owner) => BootInfoLitePublicationV1::PreparingNative {
                        _custody: Arc::clone(owner),
                    },
                    None => BootInfoLitePublicationV1::Preparing,
                }
            }
            BootInfoLitePublicationV1::Preparing
            | BootInfoLitePublicationV1::PreparingNative { .. } => {
                return Err(BootInfoLiteError::PreparationInProgress);
            }
            BootInfoLitePublicationV1::Ready(_) => {
                return Err(BootInfoLiteError::AlreadyInitialized);
            }
            BootInfoLitePublicationV1::Failed(error)
            | BootInfoLitePublicationV1::FailedNative { error, .. } => return Err(*error),
        }
    }
    // No cache lock crosses the producer; re-entry observes Preparing instead
    // of deadlocking or repeating a resource allocation.
    let prepared = build();
    let mut guard = publication.lock();
    match prepared {
        Ok(bundle) => {
            *guard = BootInfoLitePublicationV1::Ready(bundle);
            Ok(())
        }
        Err(error) => {
            *guard = match custody {
                Some(owner) => BootInfoLitePublicationV1::FailedNative {
                    error,
                    _custody: owner,
                },
                None => BootInfoLitePublicationV1::Failed(error),
            };
            Err(error)
        }
    }
}

fn build_bootinfo_lite_bundle(
    boot_info: &BootInfo,
    targets: &[BootInfoLiteTargetV1],
) -> Result<BootInfoLiteBundle, BootInfoLiteError> {
    // Bound and validate the entire selection before preparing any projection.
    // A role cannot be inferred from a reusable PID slot or silently deduplicated.
    if targets.is_empty()
        || targets.len() > 4
        || targets.iter().enumerate().any(|(index, target)| {
            !target.is_valid()
                || targets[..index]
                    .iter()
                    .any(|old| old.target_pid == target.target_pid)
        })
    {
        return Err(BootInfoLiteError::BadLayout);
    }
    let storage_endpoint = crate::iommu_bootstrap::storage_endpoint_for_boot_irq();
    let network_endpoint = crate::iommu_bootstrap::network_endpoint_for_boot_irq();
    let mut exact_service_projections = Vec::with_capacity(targets.len());
    for &target in targets {
        serial_println!(
            "[ORCH][BOOT][CHK] lite-build-target-begin target={:?}",
            target
        );
        let (bytes, readonly_sources) = build_bootinfo_lite_projection(
            boot_info,
            target,
            if target.is_network_role() {
                network_endpoint
            } else {
                storage_endpoint
            },
        )?;
        let sig = compute_signature(&bytes).ok_or_else(|| {
            log_bootinfo_lite_error("init.target_sig", BootInfoLiteError::BadLayout)
        })?;
        serial_println!(
            "[ORCH][BOOT][CHK] lite-build-target-ok target={:?} caps={} bytes={} sig=0x{:016x}",
            target,
            bootinfo_lite_cap_count(&bytes).unwrap_or(0),
            bytes.len(),
            signature_prefix(&sig)
        );
        exact_service_projections.push(BootInfoLiteProjectionV1 {
            target,
            state: BootInfoLiteState { bytes, sig },
            delivery: capability_delivery::new_ledger(),
            readonly_sources,
        });
    }

    serial_write_line(b"[ORCH][BOOT][CHK] lite-build-min-begin");
    let minimal = build_bootinfo_minimal(boot_info)?;
    serial_write_line(b"[ORCH][BOOT][CHK] lite-build-min-ok");
    let minimal_sig = compute_signature(&minimal)
        .ok_or_else(|| log_bootinfo_lite_error("init.minimal_sig", BootInfoLiteError::BadLayout))?;
    if minimal.len() > BOOTINFO_BLOCK_BYTES {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=init.minimal_oversize bytes={} limit={}",
            minimal.len(),
            BOOTINFO_BLOCK_BYTES
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    if let Some(count) = bootinfo_lite_cap_count(&minimal) {
        serial_println!(
            "[ORCH] bootinfo_min ready caps={} bytes={}",
            count,
            minimal.len()
        );
    } else {
        serial_println!(
            "[ORCH] bootinfo_min ready bytes={} caps=unknown",
            minimal.len()
        );
    }

    let bundle = BootInfoLiteBundle {
        native_resources: None,
        exact_service_projections,
        minimal_template: BootInfoLiteState {
            bytes: minimal,
            sig: minimal_sig,
        },
    };
    serial_println!(
        "[ORCH][BOOT] bootinfo_lite exact_projections={} minimal_sig=0x{:016x}",
        targets.len(),
        signature_prefix(&minimal_sig)
    );
    Ok(bundle)
}

/// Target policy before Kernel allocation; dynamic creation has no PID yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoCreationTargetV1 {
    DynamicMinimal,
    ExactReserved(BootInfoLiteTargetV1),
}

/// Snapshot a verified cache entry into owned bytes before create. Missing
/// substrate remains NotFound; no placeholder, PID inference or fallback is
/// manufactured. The cache lock never crosses a syscall or mount processing.
pub fn prepare_for_creation(
    target: BootInfoCreationTargetV1,
    rootfs: Option<BootInfoRootFs<'_>>,
    mounts: &[BootInfoMount<'_>],
) -> libos_common::Result<PreparedBootInfoV1> {
    prepare_for_creation_from(&BOOTINFO_LITE, target, rootfs, mounts)
}

fn prepare_for_creation_from(
    publication: &Mutex<BootInfoLitePublicationV1>,
    target: BootInfoCreationTargetV1,
    rootfs: Option<BootInfoRootFs<'_>>,
    mounts: &[BootInfoMount<'_>],
) -> libos_common::Result<PreparedBootInfoV1> {
    let (mut bytes, delivery, readonly_sources) = {
        let guard = publication.lock();
        let bundle = guard.ready()?;
        let (state, delivery, sources) = match target {
            BootInfoCreationTargetV1::DynamicMinimal => (&bundle.minimal_template, None, &[][..]),
            BootInfoCreationTargetV1::ExactReserved(exact) => {
                if !exact.is_valid() {
                    return Err(libos_common::Error::PermissionDenied);
                }
                let projection = bundle
                    .exact_service_projections
                    .iter()
                    .find(|projection| projection.target == exact)
                    .ok_or(libos_common::Error::NotFound)?;
                if !capability_delivery::is_available(&projection.delivery) {
                    return Err(libos_common::Error::PermissionDenied);
                }
                (
                    &projection.state,
                    Some(Arc::clone(&projection.delivery)),
                    &projection.readonly_sources[..],
                )
            }
        };
        let calc = compute_signature(&state.bytes).ok_or(libos_common::Error::IOError)?;
        if calc.bytes != state.sig.bytes
            || calc.digest != state.sig.digest
            || state.bytes.is_empty()
            || state.bytes.len() > BOOTINFO_BLOCK_BYTES
        {
            return Err(libos_common::Error::IOError);
        }
        if matches!(target, BootInfoCreationTargetV1::ExactReserved(exact)
            if exact.role == BootInfoLiteRoleV1::Diagnostics)
        {
            if let Some(reason) = diagnostics_ring_rejection(&state.bytes)
                .map_err(|_| libos_common::Error::InvalidArgument)?
            {
                return Err(reason.error());
            }
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(state.bytes.len())
            .map_err(|_| libos_common::Error::IOError)?;
        bytes.extend_from_slice(&state.bytes);
        let mut readonly_sources = Vec::new();
        readonly_sources
            .try_reserve_exact(sources.len())
            .map_err(|_| libos_common::Error::IOError)?;
        readonly_sources.extend_from_slice(sources);
        (bytes, delivery, readonly_sources)
    };
    abi::bootinfo::validate_bootinfo_blob_structure_v1(&bytes)
        .map_err(|_| libos_common::Error::IOError)?;
    append_rootfs_and_mounts(&mut bytes, rootfs, mounts)
        .map_err(|_| libos_common::Error::IOError)?;
    let (image, target) = match target {
        BootInfoCreationTargetV1::DynamicMinimal => (InitialImageBootInfoV1::dynamic(bytes)?, None),
        BootInfoCreationTargetV1::ExactReserved(exact) => {
            // Structure validation established the one bounded feature word.
            // Read owned bytes without assuming Vec storage is ABI-aligned.
            let feature_start = size_of::<ExoAbiHeaderV1>();
            let features = u64::from_le_bytes(
                bytes[feature_start..feature_start + size_of::<u64>()]
                    .try_into()
                    .map_err(|_| libos_common::Error::IOError)?,
            );
            let export = initial_export_request_for_role(
                exact.role,
                features & abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1 != 0,
                cfg!(feature = "input-bootstrap-export"),
            )?;
            let image = if let Some(export) = export {
                // Production exact-Display callers are the native KEX
                // bootstrap builders; dynamic reserved plans are rejected.
                // An advertised mechanism must fail with its creation error,
                // never retry with the export omitted.
                InitialImageBootInfoV1::reserved_with_initial_export(
                    bytes,
                    exact.target_pid,
                    export,
                )?
            } else {
                InitialImageBootInfoV1::reserved(bytes, exact.target_pid)?
            };
            (image, Some(exact))
        }
    };
    PreparedBootInfoV1::new(image, target, delivery)?.with_readonly_sources(readonly_sources)
}

fn initial_export_request_for_role(
    role: BootInfoLiteRoleV1,
    advertised: bool,
    input: bool,
) -> libos_common::Result<Option<abi::initial_image_export::InitialImageExportRequestV1>> {
    if input && role == BootInfoLiteRoleV1::Diagnostics {
        if !advertised {
            return Err(libos_common::Error::PermissionDenied);
        }
        return Ok(Some(libos_common::input_bootstrap_export::request()));
    }
    if !input && advertised && role == BootInfoLiteRoleV1::Display {
        return Ok(Some(
            libos_common::artifact_stream::display_initial_image_export_request_v1(),
        ));
    }
    Ok(None)
}

#[derive(Clone, Copy)]
struct BootInfoProjectionPolicyV1 {
    input: bool,
    storage: bool,
    net: bool,
    telemetry: bool,
    log: bool,
    spawn: bool,
    framebuffer: bool,
}

impl BootInfoProjectionPolicyV1 {
    const fn for_target(target: BootInfoLiteTargetV1) -> Self {
        match target.role {
            // DisplayOS is the storage.request_channel.v1 client; it receives
            // the same channel tokens StorageOS serves, never device authority.
            BootInfoLiteRoleV1::Display => Self {
                input: true,
                storage: true,
                net: false,
                telemetry: true,
                log: !cfg!(feature = "input-bootstrap-export"),
                spawn: true,
                framebuffer: true,
            },
            BootInfoLiteRoleV1::CpuDisplay => Self {
                input: false,
                storage: false,
                net: false,
                telemetry: true,
                log: true,
                spawn: true,
                framebuffer: false,
            },
            BootInfoLiteRoleV1::Storage => Self {
                input: false,
                storage: true,
                net: false,
                telemetry: false,
                log: false,
                spawn: false,
                framebuffer: false,
            },
            BootInfoLiteRoleV1::Network => Self {
                input: false,
                storage: false,
                net: true,
                telemetry: true,
                log: false,
                spawn: false,
                framebuffer: false,
            },
            BootInfoLiteRoleV1::Diagnostics => Self {
                input: false,
                storage: false,
                net: false,
                telemetry: true,
                log: true,
                spawn: false,
                framebuffer: false,
            },
        }
    }
}

pub(crate) fn cpu_data_capability(cap: Capability) -> bool {
    libos_common::gio_cpu_bootinfo::data_capability(cap)
}

#[cfg(test)]
fn build_bootinfo_lite(
    boot_info: &BootInfo,
    target: BootInfoLiteTargetV1,
) -> Result<Vec<u8>, BootInfoLiteError> {
    build_bootinfo_lite_projection(boot_info, target, None).map(|v| v.0)
}

fn readonly_source_preview(
    source: Capability,
) -> Result<abi::initial_image_readonly::Preview, BootInfoLiteError> {
    #[cfg(not(test))]
    {
        libos_common::initial_image_readonly::preview(source)
            .map_err(|_| BootInfoLiteError::BadLayout)
    }
    #[cfg(test)]
    {
        // Proposal fixture only; this token is never a Kernel/VM authority.
        Ok(abi::initial_image_readonly::Preview {
            version: 1,
            size: 32,
            flags: 0,
            capability: Capability {
                res_id: source.res_id,
                rights: libos_common::cap::Rights::R.bits(),
                mac: source.mac ^ 0x524f_4d4f_4445,
            },
            resource_incarnation: 1,
        })
    }
}

fn build_bootinfo_lite_projection(
    boot_info: &BootInfo,
    target: BootInfoLiteTargetV1,
    storage_endpoint: Option<u32>,
) -> Result<(Vec<u8>, Vec<capability_delivery::ReadOnlySourceV1>), BootInfoLiteError> {
    if !target.is_valid() {
        return Err(log_bootinfo_lite_error(
            "build.target.invalid",
            BootInfoLiteError::BadLayout,
        ));
    }
    let policy = BootInfoProjectionPolicyV1::for_target(target);
    let all_caps = unsafe { boot_info.cap_array() };
    if all_caps.is_empty() {
        return Err(log_bootinfo_lite_error(
            "build.service.cap_array_empty",
            BootInfoLiteError::NotFound,
        ));
    }
    let input_range = range_from_slice(all_caps, unsafe { boot_info.input_caps() })
        .map_err(|err| log_bootinfo_lite_error("build.service.input_range", err))?;
    let home_range = range_from_slice(all_caps, unsafe { boot_info.home_page_caps() })
        .map_err(|err| log_bootinfo_lite_error("build.service.home_range", err))?;
    if let Some((_, count)) = home_range
        && count as usize != abi::storage::persistent_pages::CHANNEL_PAGES
        && count as usize != abi::storage::store_pages::HOME_RECORD_PAGES
    {
        return Err(BootInfoLiteError::BadLayout);
    }
    let storage_range = range_from_slice(all_caps, unsafe { boot_info.storage_caps() })
        .map_err(|err| log_bootinfo_lite_error("build.service.storage_range", err))?;
    let net_range = range_from_slice(all_caps, unsafe { boot_info.net_caps() })
        .map_err(|err| log_bootinfo_lite_error("build.service.net_range", err))?;
    let telemetry_range =
        range_from_opt_slice(all_caps, unsafe { boot_info.telemetry_ring_caps() })
            .map_err(|err| log_bootinfo_lite_error("build.service.telemetry_range", err))?;
    let log_range = range_from_opt_slice(all_caps, unsafe { boot_info.log_ring_caps() })
        .map_err(|err| log_bootinfo_lite_error("build.service.log_range", err))?;

    let input_evidence = unsafe {
        boot_info.input_evidence_caps(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            abi::input_evidence::CONTROLLER,
        )
    }
    .map_err(|_| BootInfoLiteError::BadLayout)?;
    let evidence_projection = input_evidence.and_then(|(grant, _)| match target.role {
        BootInfoLiteRoleV1::Diagnostics => {
            Some((grant, abi::input_evidence::DIAGNOSTICS, grant.range))
        }
        BootInfoLiteRoleV1::Display | BootInfoLiteRoleV1::CpuDisplay => Some((
            grant,
            abi::input_evidence::DISPLAY,
            BootCapRangeV1 {
                offset: grant.range.offset + abi::input_evidence::TARGET_PAGE_OFFSET,
                count: abi::input_evidence::TARGET_PAGES,
            },
        )),
        _ => None,
    });
    let irq_source = boot_info
        .pci_irq_grants_for_target(libos_common::spawn_policy::ORCHESTRATOROS_PID)
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    let irq_status = boot_info
        .pci_irq_discovery_for_target(libos_common::spawn_policy::ORCHESTRATOROS_PID)
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    let storage_endpoint = storage_endpoint
        .filter(|_| target.requires_storage_activation() || target.is_network_role());
    let mut irq_entries = Vec::new();
    if policy.input || storage_endpoint.is_some() {
        if let Some(view) = irq_source.as_ref() {
            if view.header.source_owner != libos_common::spawn_policy::ORCHESTRATOROS_PID {
                return Err(BootInfoLiteError::BadLayout);
            }
            if let Some(endpoint) = storage_endpoint {
                if let Some(entry) = peripheral_pci_irq_entry(
                    view,
                    endpoint,
                    if target.is_network_role() {
                        0x1041
                    } else {
                        0x1042
                    },
                ) {
                    irq_entries.push(entry);
                }
            } else {
                irq_entries = project_pci_irq_cohort_entries(view.iter(), target)?;
            }
        }
    }
    // Storage allocates its own queue pages; Diagnostics only consumes data rings.
    // Diagnostics requires the advertised data mode and both typed ring ranges.
    // These native roles allow a missing parent DMA record. Malformed present
    // records still fail, and existing per-target DMA projection remains unchanged.
    let allocator_available =
        boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1);
    let storage_allocates_ram = target.role == BootInfoLiteRoleV1::Storage && allocator_available;
    let without_dma = storage_allocates_ram || target.cpu_only();
    let native_role_without_dma = storage_allocates_ram
        || (target.cpu_only()
            && boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1))
        || (target.role == BootInfoLiteRoleV1::Diagnostics
            && boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1)
            && telemetry_range.is_some()
            && log_range.is_some());
    let dma_view = match unsafe { boot_info.dma_pool_grants_view() } {
        Ok(view) => Some(view),
        Err(libos_common::bootinfo::BootDmaPoolGrantError::MissingRecord)
            if native_role_without_dma =>
        {
            None
        }
        Err(_) => {
            return Err(log_bootinfo_lite_error(
                "build.service.dma_grants_invalid_or_missing",
                BootInfoLiteError::BadLayout,
            ));
        }
    };
    let dma_grants = dma_view.as_ref().map_or(&[][..], |view| view.entries);

    let spawn_caps = if policy.spawn {
        Some(unsafe { boot_info.spawn_ring_caps() }.ok_or_else(|| {
            log_bootinfo_lite_error(
                "build.target.spawn_caps_missing",
                BootInfoLiteError::NotFound,
            )
        })?)
    } else {
        None
    };

    let socket_channels =
        unsafe { boot_info.net_socket_channels() }.map_err(|_| BootInfoLiteError::BadLayout)?;
    let socket_projection = match (socket_channels, target.role) {
        (Some(channels), BootInfoLiteRoleV1::Network) => {
            if channels.first_slot != 0
                || channels.slot_count as usize != abi::net::NET_XCHAN_V1_SLOT_COUNT
            {
                return Err(BootInfoLiteError::BadLayout);
            }
            Some((channels.first_slot, channels.slot_count, channels.range))
        }
        (
            Some(channels),
            role @ (BootInfoLiteRoleV1::Display | BootInfoLiteRoleV1::Diagnostics),
        ) => {
            let slot = if role == BootInfoLiteRoleV1::Display {
                abi::net::NET_XCHAN_V1_SLOT_NETWORK
            } else {
                abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS
            };
            channels
                .slot_caps(all_caps, slot)
                .ok_or(BootInfoLiteError::BadLayout)?;
            let offset = channels.range.offset
                + ((slot - channels.first_slot as usize) * abi::net::NET_XCHAN_V1_PAGES_PER_SLOT)
                    as u32;
            Some((
                slot as u16,
                1,
                BootCapRangeV1 {
                    offset,
                    count: abi::net::NET_XCHAN_V1_PAGES_PER_SLOT as u32,
                },
            ))
        }
        _ => None,
    };

    let (devices, mut configs) = if storage_endpoint.is_some() {
        // This endpoint's layout comes from the validated IOMMU controller.
        (Vec::new(), Vec::new())
    } else {
        project_virtio_inventory_for_target(
            unsafe { boot_info.virtio_devices() },
            unsafe { boot_info.virtio_pci_configs() },
            target,
        )?
    };

    let mut selected = vec![false; all_caps.len()];
    if let Some((_, _, range)) = socket_projection {
        mark_range(&mut selected, range.offset as usize, range.count as usize);
    }
    if let Some((_, _, range)) = evidence_projection {
        mark_range(&mut selected, range.offset as usize, range.count as usize);
    }

    if !without_dma {
        mark_target_dma_caps(dma_grants, target.target_pid, &mut selected)?;
    }
    if policy.input {
        if let Some((offset, count)) = input_range {
            mark_range(&mut selected, offset as usize, count as usize);
        }
    }
    if target.requires_storage_activation()
        && let Some((offset, count)) = home_range
    {
        mark_range(&mut selected, offset as usize, count as usize);
    }
    if policy.storage {
        if let Some((offset, count)) = storage_range {
            mark_range(&mut selected, offset as usize, count as usize);
        }
    }
    if policy.net {
        if let Some((offset, count)) = net_range {
            mark_range(&mut selected, offset as usize, count as usize);
        }
    }
    if policy.telemetry {
        if let Some((offset, count)) = telemetry_range {
            mark_range(&mut selected, offset as usize, count as usize);
        }
    }
    if policy.log {
        if let Some((offset, count)) = log_range {
            mark_range(&mut selected, offset as usize, count as usize);
        }
    }
    if let Some(spawn_caps) = spawn_caps {
        mark_range(
            &mut selected,
            spawn_caps.req.offset as usize,
            spawn_caps.req.count as usize,
        );
        mark_range(
            &mut selected,
            spawn_caps.resp.offset as usize,
            spawn_caps.resp.count as usize,
        );
    }
    for cfg in configs.iter() {
        let idx = cfg.cap_index as usize;
        if idx >= selected.len() {
            serial_println!(
                "[ORCH][BOOT][FAIL] stage=build.target.cfg_cap_index_oob idx={} selected_len={}",
                idx,
                selected.len()
            );
            return Err(BootInfoLiteError::BadLayout);
        }
        selected[idx] = true;
    }
    // `BootVirtioDevice::reserved` carries only a resource id, not an exact
    // capability token or custody record.  It therefore cannot authorize IRQ
    // capability projection.  Config capabilities remain selected solely by
    // their typed `cap_index` records above.
    for entry in &irq_entries {
        let index = all_caps
            .iter()
            .position(|c| *c == entry.capability)
            .ok_or(BootInfoLiteError::BadLayout)?;
        selected[index] = true;
    }
    let fb_caps = if policy.framebuffer {
        select_fb_caps_from_exact_dma_grant(
            all_caps,
            unsafe { boot_info.fb_info() },
            dma_grants,
            target.target_pid,
        )?
    } else {
        None
    };
    if let Some((fb_start, fb_count)) = fb_caps {
        mark_range(&mut selected, fb_start, fb_count);
    }

    // No other record may smuggle another service's DMA token into this
    // projection.  Apply this after every non-DMA selector and fail later if a
    // role-specific range cannot remain contiguous without foreign authority.
    enforce_target_dma_caps(
        all_caps,
        dma_grants,
        (!without_dma).then_some(target.target_pid),
        &mut selected,
    )?;

    let base_selected = selected.iter().filter(|flag| **flag).count();

    let mut map = vec![u32::MAX; all_caps.len()];
    let mut new_caps = Vec::with_capacity(base_selected);
    for (idx, cap) in all_caps.iter().enumerate() {
        if !selected[idx] {
            continue;
        }
        map[idx] = new_caps.len() as u32;
        let copy = unsafe { core::ptr::read_unaligned(cap as *const Capability) };
        new_caps.push(copy);
    }
    let mut readonly_sources = Vec::new();
    if let Some((_source, purpose, range)) = evidence_projection {
        readonly_sources
            .try_reserve_exact(range.count as usize)
            .map_err(|_| BootInfoLiteError::BadLayout)?;
        for page in 0..range.count as usize {
            if abi::input_evidence::expected_rights(purpose, page)
                != Some(libos_common::cap::Rights::R.bits())
            {
                continue;
            }
            let source_index = range.offset as usize + page;
            let source = *all_caps
                .get(source_index)
                .ok_or(BootInfoLiteError::BadLayout)?;
            let preview = readonly_source_preview(source)?;
            if !preview.canonical_for(source) {
                return Err(BootInfoLiteError::BadLayout);
            }
            let target_index = *map.get(source_index).ok_or(BootInfoLiteError::BadLayout)? as usize;
            let target_cap = new_caps
                .get_mut(target_index)
                .ok_or(BootInfoLiteError::BadLayout)?;
            if *target_cap != source {
                return Err(BootInfoLiteError::BadLayout);
            }
            *target_cap = preview.capability;
            readonly_sources.push(capability_delivery::ReadOnlySourceV1 { source, preview });
        }
    }

    let projected_dma_grants = if without_dma {
        Vec::new()
    } else {
        project_target_dma_grants(dma_grants, target.target_pid, &map, &new_caps)?
    };

    let projected_spawn_caps = spawn_caps
        .map(|spawn_caps| project_spawn_cap_ranges(&map, spawn_caps))
        .transpose()?;

    if target.cpu_only()
        && (evidence_projection.is_none()
            || telemetry_range.is_none()
            || log_range.is_none()
            || projected_spawn_caps.is_none()
            || !devices.is_empty()
            || !configs.is_empty()
            || !irq_entries.is_empty()
            || fb_caps.is_some()
            || !projected_dma_grants.is_empty()
            || new_caps.iter().any(|cap| !cpu_data_capability(*cap))
            || readonly_sources
                .iter()
                .any(|item| !cpu_data_capability(item.source)))
    {
        return Err(BootInfoLiteError::BadLayout);
    }

    for cfg in configs.iter_mut() {
        let old = cfg.cap_index as u32;
        if old as usize >= map.len() {
            serial_println!(
                "[ORCH][BOOT][FAIL] stage=build.target.cfg_map_oob old={} map_len={}",
                old,
                map.len()
            );
            return Err(BootInfoLiteError::BadLayout);
        }
        let mapped = map[old as usize];
        if mapped == u32::MAX {
            serial_println!(
                "[ORCH][BOOT][FAIL] stage=build.target.cfg_map_missing old={} map_len={}",
                old,
                map.len()
            );
            return Err(BootInfoLiteError::BadLayout);
        }
        cfg.cap_index = u16::try_from(mapped).map_err(|_| BootInfoLiteError::BadLayout)?;
    }

    let virtio_header = BootVirtioHeader {
        total_length: (size_of::<BootVirtioHeader>()
            + devices.len() * size_of::<BootVirtioDevice>()
            + configs.len() * size_of::<BootVirtioPciConfig>()) as u32,
        device_count: devices.len() as u16,
        config_count: configs.len() as u16,
    };

    let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
        (
            abi::version::EXO_ABI_ARCH_AARCH64,
            abi::version::EXO_ABI_CALLCONV_AAPCS64,
        )
    } else {
        (
            abi::version::EXO_ABI_ARCH_X86_64,
            abi::version::EXO_ABI_CALLCONV_SYSV64,
        )
    };
    let mut buf = Vec::new();
    // Projection cannot advertise a mechanism absent from the immutable input.
    let feature_bits = boot_info
        .abi_features()
        .ok_or(BootInfoLiteError::BadLayout)?;
    let header_len = (size_of::<ExoAbiHeaderV1>() + feature_bits.len() * size_of::<u64>()) as u16;
    let header = ExoAbiHeaderV1 {
        magic: abi::version::EXO_ABI_MAGIC,
        abi_major: abi::version::EXO_ABI_MAJOR,
        abi_minor: abi::version::EXO_ABI_MINOR,
        header_len,
        arch_id,
        endian: abi::version::EXO_ABI_ENDIAN_LE,
        ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
        callconv,
        feature_bits_len: feature_bits.len() as u16,
        reserved0: 0,
        bootinfo_len: 0,
    };
    buf.extend_from_slice(&encode_bootinfo_header(&header));
    buf.extend_from_slice(as_bytes_slice(feature_bits));

    push_record(&mut buf, BOOTREC_CAP_ARRAY, as_bytes_slice(&new_caps));
    push_record(
        &mut buf,
        BOOTREC_MEM_TOTAL,
        &boot_info.mem_bytes_total().to_le_bytes(),
    );

    let mut virtio_payload = Vec::new();
    virtio_payload.extend_from_slice(as_bytes(&virtio_header));
    if !devices.is_empty() {
        virtio_payload.extend_from_slice(as_bytes_slice(&devices));
    }
    if !configs.is_empty() {
        virtio_payload.extend_from_slice(as_bytes_slice(&configs));
    }
    push_record(&mut buf, BOOTREC_VIRTIO, &virtio_payload);

    let empty_fb = BootFbInfo {
        width: 0,
        height: 0,
        pitch: 0,
        bpp: 0,
        fb_range_cap: abi::bootinfo::BootCapability {
            res_id: 0,
            rights: 0,
            mac: 0,
        },
    };
    let fb = if policy.framebuffer {
        unsafe { boot_info.fb_info() }
    } else {
        &empty_fb
    };
    push_record(&mut buf, BOOTREC_FB, as_bytes(fb));

    if !projected_dma_grants.is_empty() {
        let canonical_digest = boot_dma_pool_canonical_digest(&projected_dma_grants);
        let grant_header = BootDmaPoolGrantsHeaderV1 {
            schema_version: BOOT_DMA_POOL_GRANT_SCHEMA_V1,
            entry_size: size_of::<BootDmaPoolGrantV1>() as u16,
            entry_count: projected_dma_grants.len() as u16,
            reserved0: 0,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            arch_id,
            reserved1: [0; 3],
            grantor_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            reserved2: 0,
            record_identity: boot_dma_pool_record_identity(
                abi::version::EXO_ABI_MAJOR,
                abi::version::EXO_ABI_MINOR,
                arch_id,
                libos_common::spawn_policy::ORCHESTRATOROS_PID,
                canonical_digest,
            ),
            canonical_digest,
        };
        let mut payload = Vec::with_capacity(
            size_of::<BootDmaPoolGrantsHeaderV1>()
                + projected_dma_grants.len() * size_of::<BootDmaPoolGrantV1>(),
        );
        payload.extend_from_slice(as_bytes(&grant_header));
        payload.extend_from_slice(as_bytes_slice(&projected_dma_grants));
        push_record(&mut buf, BOOTREC_DMA_POOL_GRANTS, &payload);
    }
    if let Some(range) = project_cap_range(&map, input_range, policy.input)? {
        push_record(&mut buf, BOOTREC_INPUT_CAPS, as_bytes(&range));
    }
    if let Some(range) = project_cap_range(&map, home_range, target.requires_storage_activation())?
    {
        push_record(
            &mut buf,
            abi::bootinfo::BOOTREC_HOME_PAGE_CAPS_V1,
            as_bytes(&range),
        );
    }
    if let Some(range) = project_cap_range(&map, storage_range, policy.storage)? {
        push_record(&mut buf, BOOTREC_STORAGE_CAPS, as_bytes(&range));
    }
    if let Some(range) = project_cap_range(&map, net_range, policy.net)? {
        push_record(&mut buf, BOOTREC_NET_CAPS, as_bytes(&range));
    }
    if let Some((first, count, range)) = socket_projection {
        let projected = project_cap_range(&map, Some((range.offset, range.count)), true)?
            .ok_or(BootInfoLiteError::BadLayout)?;
        let channels =
            abi::net::BootNetSocketCapsV1::new(first, count, projected.offset, &new_caps)
                .ok_or(BootInfoLiteError::BadLayout)?;
        push_record(
            &mut buf,
            abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1,
            &channels.encode(),
        );
    }
    if let Some(range) = project_cap_range(&map, telemetry_range, policy.telemetry)? {
        push_record(&mut buf, BOOTREC_TELEMETRY_RING_CAPS, as_bytes(&range));
    }
    if let Some(range) = project_cap_range(&map, log_range, policy.log)? {
        push_record(&mut buf, BOOTREC_LOG_RING_CAPS, as_bytes(&range));
    }
    if let Some((source, purpose, range)) = evidence_projection {
        let range = project_cap_range(&map, Some((range.offset, range.count)), true)?
            .ok_or(BootInfoLiteError::BadLayout)?;
        let grant = abi::input_evidence::Grant::new(
            purpose,
            source.source_owner,
            target.target_pid,
            source.generation,
            range,
            &new_caps,
        )
        .ok_or(BootInfoLiteError::BadLayout)?;
        push_record(
            &mut buf,
            abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1,
            as_bytes(&grant),
        );
    }
    if !irq_entries.is_empty() {
        let source = irq_source.as_ref().ok_or(BootInfoLiteError::BadLayout)?;
        let header = abi::pci_irq::Header::new(
            source.header.source_owner,
            target.target_pid,
            source.header.generation,
            source.header.firmware_digest,
            &irq_entries,
        )
        .ok_or(BootInfoLiteError::BadLayout)?;
        if irq_entries
            .iter()
            .any(|e| !new_caps.contains(&e.capability))
        {
            return Err(BootInfoLiteError::BadLayout);
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(
                size_of::<abi::pci_irq::Header>()
                    + irq_entries.len() * size_of::<abi::pci_irq::Entry>(),
            )
            .map_err(|_| BootInfoLiteError::BadLayout)?;
        payload.extend_from_slice(as_bytes(&header));
        payload.extend_from_slice(as_bytes_slice(&irq_entries));
        push_record(&mut buf, abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1, &payload);
    }
    // Keep the firmware witness that authenticates the projected IRQ entries.
    if policy.input || !irq_entries.is_empty() {
        if let Some(mut status) = irq_status {
            status.target_pid = target.target_pid;
            push_record(
                &mut buf,
                abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1,
                as_bytes(&status),
            );
        }
    }
    if let Some(spawn_range) = projected_spawn_caps {
        push_record(&mut buf, BOOTREC_SPAWN_RING_CAPS, as_bytes(&spawn_range));
    }
    push_record(&mut buf, abi::bootinfo::BOOTREC_END, &[]);

    if buf.len() > BOOTINFO_BLOCK_BYTES {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=build.target.buf_oversize actual={} limit={}",
            buf.len(),
            BOOTINFO_BLOCK_BYTES
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    let bootinfo_len = u32::try_from(buf.len()).map_err(|_| BootInfoLiteError::BadLayout)?;
    let len_offset = core::mem::offset_of!(ExoAbiHeaderV1, bootinfo_len);
    buf[len_offset..len_offset + 4].copy_from_slice(&bootinfo_len.to_le_bytes());

    Ok((buf, readonly_sources))
}

fn project_pci_irq_cohort_entries(
    source: impl IntoIterator<Item = abi::pci_irq::Entry>,
    target: BootInfoLiteTargetV1,
) -> Result<Vec<abi::pci_irq::Entry>, BootInfoLiteError> {
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(3)
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    let mut inputs = 0;
    let mut graphics = 0;
    for entry in source {
        if !entry.canonical() {
            return Err(BootInfoLiteError::BadLayout);
        }
        if entry.vendor_id != 0x1af4 {
            continue;
        }
        match entry.device_id {
            0x1052 => {
                inputs += 1;
                if inputs > 2 {
                    return Err(BootInfoLiteError::BadLayout);
                }
            }
            0x1050
                if target.role == BootInfoLiteRoleV1::Display
                    && target.target_pid == libos_common::spawn_policy::DISPLAYOS_PID =>
            {
                graphics += 1;
                if graphics > 1 {
                    return Err(BootInfoLiteError::BadLayout);
                }
            }
            _ => continue,
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn peripheral_pci_irq_entry(
    source: &abi::pci_irq::View<'_>,
    endpoint: u32,
    device_id: u16,
) -> Option<abi::pci_irq::Entry> {
    let mut entries = source.iter().filter(|entry| entry.endpoint == endpoint);
    let entry = entries.next()?;
    if entries.next().is_some()
        || entry.vendor_id != 0x1af4
        || entry.device_id != device_id
        || entry.trigger != 4
        || source.iter().any(|other| {
            other.endpoint != endpoint
                && other.intid == entry.intid
                && other.vendor_id == 0x1af4
                && matches!(other.device_id, 0x1052 | 0x1050 | 0x1041 | 0x1042)
        })
    {
        return None;
    }
    Some(entry)
}

fn build_bootinfo_minimal(boot_info: &BootInfo) -> Result<Vec<u8>, BootInfoLiteError> {
    let (arch_id, callconv) = if cfg!(target_arch = "aarch64") {
        (
            abi::version::EXO_ABI_ARCH_AARCH64,
            abi::version::EXO_ABI_CALLCONV_AAPCS64,
        )
    } else {
        (
            abi::version::EXO_ABI_ARCH_X86_64,
            abi::version::EXO_ABI_CALLCONV_SYSV64,
        )
    };
    let feature_bits = boot_info
        .abi_features()
        .ok_or(BootInfoLiteError::BadLayout)?;
    let header_len = (size_of::<ExoAbiHeaderV1>() + feature_bits.len() * size_of::<u64>()) as u16;
    let mem_total = boot_info.mem_bytes_total();
    let virtio_header = BootVirtioHeader {
        total_length: size_of::<BootVirtioHeader>() as u32,
        device_count: 0,
        config_count: 0,
    };
    let fb = BootFbInfo {
        width: 0,
        height: 0,
        pitch: 0,
        bpp: 0,
        fb_range_cap: abi::bootinfo::BootCapability {
            res_id: 0,
            rights: 0,
            mac: 0,
        },
    };
    let empty_range = BootCapRangeV1 {
        offset: 0,
        count: 0,
    };
    let spawn_range = BootSpawnRingCapsV1 {
        req: empty_range,
        resp: empty_range,
    };
    let total_size = {
        let mut total = header_len as usize;
        total += record_total_len(0);
        total += record_total_len(size_of::<u64>());
        total += record_total_len(size_of::<BootVirtioHeader>());
        total += record_total_len(size_of::<BootFbInfo>());
        total += record_total_len(size_of::<BootCapRangeV1>()) * 5;
        total += record_total_len(size_of::<BootSpawnRingCapsV1>());
        total += record_total_len(0);
        total
    };
    if total_size > BOOTINFO_BLOCK_BYTES {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=build.minimal.total_oversize actual={} limit={}",
            total_size,
            BOOTINFO_BLOCK_BYTES
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    let header = ExoAbiHeaderV1 {
        magic: abi::version::EXO_ABI_MAGIC,
        abi_major: abi::version::EXO_ABI_MAJOR,
        abi_minor: abi::version::EXO_ABI_MINOR,
        header_len,
        arch_id,
        endian: abi::version::EXO_ABI_ENDIAN_LE,
        ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
        callconv,
        feature_bits_len: feature_bits.len() as u16,
        reserved0: 0,
        bootinfo_len: total_size as u32,
    };

    let mut buf = Vec::new();
    buf.extend_from_slice(&encode_bootinfo_header(&header));
    buf.extend_from_slice(as_bytes_slice(feature_bits));
    push_record(&mut buf, BOOTREC_CAP_ARRAY, &[]);
    push_record(&mut buf, BOOTREC_MEM_TOTAL, &mem_total.to_le_bytes());
    push_record(&mut buf, BOOTREC_VIRTIO, as_bytes(&virtio_header));
    push_record(&mut buf, BOOTREC_FB, as_bytes(&fb));
    push_record(&mut buf, BOOTREC_INPUT_CAPS, as_bytes(&empty_range));
    push_record(&mut buf, BOOTREC_STORAGE_CAPS, as_bytes(&empty_range));
    push_record(&mut buf, BOOTREC_NET_CAPS, as_bytes(&empty_range));
    push_record(
        &mut buf,
        BOOTREC_TELEMETRY_RING_CAPS,
        as_bytes(&empty_range),
    );
    push_record(&mut buf, BOOTREC_LOG_RING_CAPS, as_bytes(&empty_range));
    push_record(&mut buf, BOOTREC_SPAWN_RING_CAPS, as_bytes(&spawn_range));
    push_record(&mut buf, abi::bootinfo::BOOTREC_END, &[]);

    if buf.len() > total_size {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=build.minimal.buf_oversize actual={} expected={}",
            buf.len(),
            total_size
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    if buf.len() < total_size {
        buf.resize(total_size, 0);
    }
    Ok(buf)
}

// The repr(C) header has padding at bytes 18..20. Reading a Rust struct as
// bytes can expose uninitialized padding and make the content digest unstable.
fn encode_bootinfo_header(header: &ExoAbiHeaderV1) -> [u8; size_of::<ExoAbiHeaderV1>()] {
    let mut bytes = [0u8; size_of::<ExoAbiHeaderV1>()];
    bytes[0..4].copy_from_slice(&header.magic.to_le_bytes());
    bytes[4..6].copy_from_slice(&header.abi_major.to_le_bytes());
    bytes[6..8].copy_from_slice(&header.abi_minor.to_le_bytes());
    bytes[8..10].copy_from_slice(&header.header_len.to_le_bytes());
    bytes[10] = header.arch_id;
    bytes[11] = header.endian;
    bytes[12] = header.ptr_width;
    bytes[13] = header.callconv;
    bytes[14..16].copy_from_slice(&header.feature_bits_len.to_le_bytes());
    bytes[16..18].copy_from_slice(&header.reserved0.to_le_bytes());
    bytes[20..24].copy_from_slice(&header.bootinfo_len.to_le_bytes());
    bytes
}

fn record_total_len(payload_len: usize) -> usize {
    align_up(size_of::<BootRecordHeader>() + payload_len, BOOTINFO_ALIGN)
}

fn push_record(buf: &mut Vec<u8>, record_type: u16, payload: &[u8]) {
    let header = BootRecordHeader {
        record_type,
        version: BOOTREC_VERSION_V1,
        len: payload.len() as u32,
    };
    buf.extend_from_slice(as_bytes(&header));
    buf.extend_from_slice(payload);
    let pad = align_up(buf.len(), BOOTINFO_ALIGN) - buf.len();
    if pad > 0 {
        buf.extend(core::iter::repeat_n(0u8, pad));
    }
}

fn append_rootfs_and_mounts(
    buf: &mut Vec<u8>,
    rootfs: Option<BootInfoRootFs<'_>>,
    mounts: &[BootInfoMount<'_>],
) -> Result<(), BootInfoLiteError> {
    let end_off = find_bootinfo_end_offset(buf).ok_or_else(|| {
        log_bootinfo_lite_error("append.end_record_missing", BootInfoLiteError::BadLayout)
    })?;
    buf.truncate(end_off);
    if let Some(root) = rootfs {
        let payload = build_rootfs_payload(root)?;
        push_record(buf, BOOTREC_ROOTFS, &payload);
    }
    if !mounts.is_empty() {
        let payload = build_mount_table_payload(mounts)?;
        push_record(buf, BOOTREC_MOUNT_TABLE, &payload);
    }
    let end_header = BootRecordHeader {
        record_type: abi::bootinfo::BOOTREC_END,
        version: BOOTREC_VERSION_V1,
        len: 0,
    };
    buf.extend_from_slice(as_bytes(&end_header));
    let pad = align_up(buf.len(), BOOTINFO_ALIGN) - buf.len();
    if pad > 0 {
        buf.extend(core::iter::repeat_n(0u8, pad));
    }
    if buf.len() < size_of::<ExoAbiHeaderV1>() {
        return Err(log_bootinfo_lite_error(
            "append.header_too_short",
            BootInfoLiteError::BadLayout,
        ));
    }
    let total_len = u32::try_from(buf.len()).map_err(|_| BootInfoLiteError::BadLayout)?;
    let len_offset = core::mem::offset_of!(ExoAbiHeaderV1, bootinfo_len);
    buf[len_offset..len_offset + 4].copy_from_slice(&total_len.to_le_bytes());
    Ok(())
}

fn find_bootinfo_end_offset(buf: &[u8]) -> Option<usize> {
    if buf.len() < size_of::<ExoAbiHeaderV1>() {
        return None;
    }
    let hdr = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ExoAbiHeaderV1) };
    let mut offset = hdr.header_len as usize;
    if offset < size_of::<ExoAbiHeaderV1>() || offset > buf.len() {
        return None;
    }
    while offset + size_of::<BootRecordHeader>() <= buf.len() {
        let rec = unsafe {
            core::ptr::read_unaligned(buf.as_ptr().add(offset) as *const BootRecordHeader)
        };
        if rec.record_type == abi::bootinfo::BOOTREC_END && rec.len == 0 {
            return Some(offset);
        }
        let total = record_total_len(rec.len as usize);
        offset = offset.saturating_add(total);
    }
    None
}

fn build_rootfs_payload(root: BootInfoRootFs<'_>) -> Result<Vec<u8>, BootInfoLiteError> {
    let header_len = size_of::<BootRootFsV1>();
    let mut payload = vec![0; header_len];
    let mut cursor = header_len;
    let source_off = if root.source.is_empty() {
        0
    } else {
        let off = cursor;
        payload.extend_from_slice(root.source.as_bytes());
        cursor += root.source.len();
        off
    };
    let options_off = if root.options.is_empty() {
        0
    } else {
        let off = cursor;
        payload.extend_from_slice(root.options.as_bytes());
        off
    };
    let hdr = BootRootFsV1 {
        kind: root.kind,
        flags: root.flags,
        source_off: source_off as u32,
        source_len: root.source.len() as u32,
        options_off: options_off as u32,
        options_len: root.options.len() as u32,
    };
    unsafe {
        let ptr = payload.as_mut_ptr() as *mut BootRootFsV1;
        core::ptr::write_unaligned(ptr, hdr);
    }
    Ok(payload)
}

fn build_mount_table_payload(mounts: &[BootInfoMount<'_>]) -> Result<Vec<u8>, BootInfoLiteError> {
    let header_len = size_of::<BootMountTableHeaderV1>();
    let record_len = size_of::<BootMountRecordV1>();
    let records_len = record_len.checked_mul(mounts.len()).ok_or_else(|| {
        log_bootinfo_lite_error(
            "mount_table.records_len_overflow",
            BootInfoLiteError::BadLayout,
        )
    })?;
    let mut payload = vec![0; header_len + records_len];
    let mut cursor = header_len + records_len;
    for (idx, mount) in mounts.iter().enumerate() {
        let source_off = if mount.source.is_empty() {
            0
        } else {
            let off = cursor;
            payload.extend_from_slice(mount.source.as_bytes());
            cursor += mount.source.len();
            off
        };
        let target_off = if mount.target.is_empty() {
            0
        } else {
            let off = cursor;
            payload.extend_from_slice(mount.target.as_bytes());
            cursor += mount.target.len();
            off
        };
        let fstype_off = if mount.fstype.is_empty() {
            0
        } else {
            let off = cursor;
            payload.extend_from_slice(mount.fstype.as_bytes());
            cursor += mount.fstype.len();
            off
        };
        let options_off = if mount.options.is_empty() {
            0
        } else {
            let off = cursor;
            payload.extend_from_slice(mount.options.as_bytes());
            cursor += mount.options.len();
            off
        };
        let entry = BootMountRecordV1 {
            kind: mount.kind,
            flags: mount.flags,
            source_off: source_off as u32,
            source_len: mount.source.len() as u32,
            target_off: target_off as u32,
            target_len: mount.target.len() as u32,
            fstype_off: fstype_off as u32,
            fstype_len: mount.fstype.len() as u32,
            options_off: options_off as u32,
            options_len: mount.options.len() as u32,
        };
        let off = header_len + idx * record_len;
        unsafe {
            let ptr = payload.as_mut_ptr().add(off) as *mut BootMountRecordV1;
            core::ptr::write_unaligned(ptr, entry);
        }
    }
    let header = BootMountTableHeaderV1 {
        count: mounts.len() as u32,
        reserved: 0,
    };
    unsafe {
        let ptr = payload.as_mut_ptr() as *mut BootMountTableHeaderV1;
        core::ptr::write_unaligned(ptr, header);
    }
    Ok(payload)
}

fn range_from_slice(
    all: &[Capability],
    slice: &[Capability],
) -> Result<Option<(u32, u32)>, BootInfoLiteError> {
    if slice.is_empty() {
        return Ok(None);
    }
    let cap_size = size_of::<Capability>();
    let base = all.as_ptr() as usize;
    let ptr = slice.as_ptr() as usize;
    if ptr < base {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=range_from_slice.ptr_before_base base=0x{:x} ptr=0x{:x}",
            base,
            ptr
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    let offset = (ptr - base) / cap_size;
    Ok(Some((offset as u32, slice.len() as u32)))
}

fn range_from_opt_slice(
    all: &[Capability],
    slice: Option<&[Capability]>,
) -> Result<Option<(u32, u32)>, BootInfoLiteError> {
    match slice {
        Some(s) => range_from_slice(all, s),
        None => Ok(None),
    }
}

fn map_offset(map: &[u32], old: u32) -> Result<u32, BootInfoLiteError> {
    let idx = old as usize;
    if idx >= map.len() {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=map_offset.idx_oob old={} map_len={}",
            old,
            map.len()
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    let new = map[idx];
    if new == u32::MAX {
        serial_println!(
            "[ORCH][BOOT][FAIL] stage=map_offset.missing old={} map_len={}",
            old,
            map.len()
        );
        return Err(BootInfoLiteError::BadLayout);
    }
    Ok(new)
}

fn checked_cap_bounds(
    len: usize,
    offset: u32,
    count: u32,
) -> Result<(usize, usize), BootInfoLiteError> {
    let start = offset as usize;
    let end = start
        .checked_add(count as usize)
        .ok_or(BootInfoLiteError::BadLayout)?;
    if count == 0 || end > len {
        return Err(BootInfoLiteError::BadLayout);
    }
    Ok((start, end))
}

fn mark_target_dma_caps(
    grants: &[BootDmaPoolGrantV1],
    target_pid: u32,
    selected: &mut [bool],
) -> Result<(), BootInfoLiteError> {
    for grant in grants.iter().copied() {
        let (start, end) = checked_cap_bounds(selected.len(), grant.offset, grant.count)?;
        if grant.owner_pid == target_pid {
            for item in selected.iter_mut().take(end).skip(start) {
                *item = true;
            }
        }
    }
    Ok(())
}

fn enforce_target_dma_caps(
    all_caps: &[Capability],
    grants: &[BootDmaPoolGrantV1],
    target_pid: Option<u32>,
    selected: &mut [bool],
) -> Result<(), BootInfoLiteError> {
    if all_caps.len() != selected.len() {
        return Err(BootInfoLiteError::BadLayout);
    }
    for grant in grants.iter().copied() {
        let (start, end) = checked_cap_bounds(selected.len(), grant.offset, grant.count)?;
        let retain = Some(grant.owner_pid) == target_pid;
        for item in selected.iter_mut().take(end).skip(start) {
            *item = retain;
        }
    }
    // A capability is a bearer token: copying the same `(res_id, rights, mac)`
    // outside its typed grant would otherwise bypass index-range filtering.
    // Clear every selected alias of an excluded grant token. With no parent
    // DMA consumer, every grant is excluded, including grants for this PID.
    // If an alias also
    // appears in a target grant or typed service range, later projection
    // continuity checks fail closed instead of silently changing custody.
    let mut foreign_tokens = Vec::new();
    for grant in grants
        .iter()
        .copied()
        .filter(|grant| Some(grant.owner_pid) != target_pid)
    {
        let (start, end) = checked_cap_bounds(all_caps.len(), grant.offset, grant.count)?;
        for foreign in all_caps[start..end].iter().copied() {
            foreign_tokens.push((foreign.res_id, foreign.rights, foreign.mac));
        }
    }
    foreign_tokens.sort_unstable();
    foreign_tokens.dedup();
    for (candidate, keep) in all_caps.iter().copied().zip(selected.iter_mut()) {
        if *keep
            && foreign_tokens
                .binary_search(&(candidate.res_id, candidate.rights, candidate.mac))
                .is_ok()
        {
            *keep = false;
        }
    }
    Ok(())
}

fn project_target_dma_grants(
    grants: &[BootDmaPoolGrantV1],
    target_pid: u32,
    map: &[u32],
    projected_caps: &[Capability],
) -> Result<Vec<BootDmaPoolGrantV1>, BootInfoLiteError> {
    let mut projected = Vec::new();
    for source in grants
        .iter()
        .copied()
        .filter(|grant| grant.owner_pid == target_pid)
    {
        let _ = checked_cap_bounds(map.len(), source.offset, source.count)?;
        let new_offset = map_offset(map, source.offset)?;
        for relative in 0..source.count {
            let old = source
                .offset
                .checked_add(relative)
                .ok_or(BootInfoLiteError::BadLayout)?;
            let expected = new_offset
                .checked_add(relative)
                .ok_or(BootInfoLiteError::BadLayout)?;
            if map.get(old as usize).copied() != Some(expected) {
                return Err(log_bootinfo_lite_error(
                    "build.target.dma_projection_not_contiguous",
                    BootInfoLiteError::BadLayout,
                ));
            }
        }
        let start = new_offset as usize;
        let end = start
            .checked_add(source.count as usize)
            .ok_or(BootInfoLiteError::BadLayout)?;
        let caps = projected_caps
            .get(start..end)
            .ok_or(BootInfoLiteError::BadLayout)?;
        let capability_digest = boot_dma_capability_digest(caps);
        projected.push(BootDmaPoolGrantV1 {
            grant_id: boot_dma_grant_id(
                source.owner_pid,
                source.generation,
                new_offset,
                source.count,
                capability_digest,
            ),
            owner_pid: source.owner_pid,
            generation: source.generation,
            offset: new_offset,
            count: source.count,
            capability_digest,
        });
    }
    Ok(projected)
}

fn project_cap_range(
    map: &[u32],
    source: Option<(u32, u32)>,
    allowed: bool,
) -> Result<Option<BootCapRangeV1>, BootInfoLiteError> {
    let Some((offset, count)) = source.filter(|(_, count)| allowed && *count > 0) else {
        return Ok(None);
    };
    project_required_cap_range(
        map,
        BootCapRangeV1 { offset, count },
        "build.target.range_projection_not_contiguous",
    )
    .map(Some)
}

fn project_required_cap_range(
    map: &[u32],
    source: BootCapRangeV1,
    failure_stage: &'static str,
) -> Result<BootCapRangeV1, BootInfoLiteError> {
    let _ = checked_cap_bounds(map.len(), source.offset, source.count)?;
    let projected_offset = map_offset(map, source.offset)?;
    for relative in 0..source.count {
        let old = source
            .offset
            .checked_add(relative)
            .ok_or(BootInfoLiteError::BadLayout)?;
        let expected = projected_offset
            .checked_add(relative)
            .ok_or(BootInfoLiteError::BadLayout)?;
        if map.get(old as usize).copied() != Some(expected) {
            return Err(log_bootinfo_lite_error(
                failure_stage,
                BootInfoLiteError::BadLayout,
            ));
        }
    }
    Ok(BootCapRangeV1 {
        offset: projected_offset,
        count: source.count,
    })
}

fn cap_ranges_overlap(
    left: BootCapRangeV1,
    right: BootCapRangeV1,
) -> Result<bool, BootInfoLiteError> {
    if left.count == 0 || right.count == 0 {
        return Err(BootInfoLiteError::BadLayout);
    }
    let left_end = left
        .offset
        .checked_add(left.count)
        .ok_or(BootInfoLiteError::BadLayout)?;
    let right_end = right
        .offset
        .checked_add(right.count)
        .ok_or(BootInfoLiteError::BadLayout)?;
    Ok(left.offset < right_end && right.offset < left_end)
}

fn project_spawn_cap_ranges(
    map: &[u32],
    source: BootSpawnRingCapsV1,
) -> Result<BootSpawnRingCapsV1, BootInfoLiteError> {
    if cap_ranges_overlap(source.req, source.resp)? {
        return Err(log_bootinfo_lite_error(
            "build.target.spawn_ranges_overlap",
            BootInfoLiteError::BadLayout,
        ));
    }
    let req = project_required_cap_range(
        map,
        source.req,
        "build.target.spawn_req_projection_not_contiguous",
    )?;
    let resp = project_required_cap_range(
        map,
        source.resp,
        "build.target.spawn_resp_projection_not_contiguous",
    )?;
    if cap_ranges_overlap(req, resp)? {
        return Err(log_bootinfo_lite_error(
            "build.target.projected_spawn_ranges_overlap",
            BootInfoLiteError::BadLayout,
        ));
    }
    Ok(BootSpawnRingCapsV1 { req, resp })
}

fn virtio_device_allowed_for_target(target: BootInfoLiteTargetV1, device_id: u16) -> bool {
    match target.role {
        BootInfoLiteRoleV1::Display => matches!(device_id, 0x1050 | 0x1052 | 0x0010 | 0x0012),
        BootInfoLiteRoleV1::Storage => matches!(device_id, 0x1001 | 0x1042 | 0x0002),
        BootInfoLiteRoleV1::Network => matches!(device_id, 0x1000 | 0x1041 | 0x0001),
        BootInfoLiteRoleV1::Diagnostics | BootInfoLiteRoleV1::CpuDisplay => false,
    }
}

fn project_virtio_inventory_for_target(
    devices: &[BootVirtioDevice],
    configs: &[BootVirtioPciConfig],
    target: BootInfoLiteTargetV1,
) -> Result<(Vec<BootVirtioDevice>, Vec<BootVirtioPciConfig>), BootInfoLiteError> {
    let mut projected_devices = Vec::new();
    let mut projected_configs = Vec::new();
    for mut device in devices
        .iter()
        .copied()
        .filter(|device| virtio_device_allowed_for_target(target, device.device_id))
    {
        let start = device.config_index_base as usize;
        let end = start
            .checked_add(device.config_count as usize)
            .ok_or(BootInfoLiteError::BadLayout)?;
        let device_configs = configs
            .get(start..end)
            .ok_or(BootInfoLiteError::BadLayout)?;
        device.config_index_base =
            u16::try_from(projected_configs.len()).map_err(|_| BootInfoLiteError::BadLayout)?;
        // The legacy field is only an IRQ resource-id hint.  It is neither an
        // exact capability token nor a custody-bearing record, so do not expose
        // it as part of a recipient projection.
        device.reserved = 0;
        projected_configs.extend_from_slice(device_configs);
        projected_devices.push(device);
    }
    Ok((projected_devices, projected_configs))
}

fn mark_range(selected: &mut [bool], offset: usize, count: usize) {
    if count == 0 {
        return;
    }
    let end = offset.saturating_add(count).min(selected.len());
    for item in selected.iter_mut().take(end).skip(offset) {
        *item = true;
    }
}

fn select_fb_caps_from_exact_dma_grant(
    all_caps: &[Capability],
    fb_info: &abi::bootinfo::BootFbInfo,
    grants: &[BootDmaPoolGrantV1],
    target_pid: u32,
) -> Result<Option<(usize, usize)>, BootInfoLiteError> {
    let bytes = u64::from(fb_info.pitch)
        .checked_mul(u64::from(fb_info.height))
        .ok_or(BootInfoLiteError::BadLayout)?;
    if bytes == 0 {
        let cap = fb_info.fb_range_cap;
        if fb_info.width == 0
            && fb_info.height == 0
            && fb_info.pitch == 0
            && fb_info.bpp == 0
            && cap.res_id == 0
            && cap.rights == 0
            && cap.mac == 0
        {
            return Ok(None);
        }
        return Err(log_bootinfo_lite_error(
            "build.target.framebuffer_incomplete",
            BootInfoLiteError::BadLayout,
        ));
    }
    let pages_u64 = bytes
        .checked_add(0xFFF)
        .ok_or(BootInfoLiteError::BadLayout)?
        >> 12;
    let pages = usize::try_from(pages_u64).map_err(|_| BootInfoLiteError::BadLayout)?;
    if pages == 0 || pages > all_caps.len() {
        return Err(BootInfoLiteError::BadLayout);
    }

    let expected = fb_info.fb_range_cap;
    let mut exact = None;
    for grant in grants
        .iter()
        .copied()
        .filter(|grant| grant.owner_pid == target_pid && grant.count as usize >= pages)
    {
        let (start, _) = checked_cap_bounds(all_caps.len(), grant.offset, grant.count)?;
        let Some(first) = all_caps.get(start).copied() else {
            return Err(BootInfoLiteError::BadLayout);
        };
        if first.res_id == expected.res_id
            && first.rights == expected.rights
            && first.mac == expected.mac
        {
            if exact.replace((start, pages)).is_some() {
                return Err(log_bootinfo_lite_error(
                    "build.target.framebuffer_exact_grant_ambiguous",
                    BootInfoLiteError::BadLayout,
                ));
            }
        }
    }
    exact.map(Some).ok_or_else(|| {
        log_bootinfo_lite_error(
            "build.target.framebuffer_exact_grant_missing",
            BootInfoLiteError::BadLayout,
        )
    })
}

fn as_bytes<T>(val: &T) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts((val as *const T).cast::<u8>(), core::mem::size_of::<T>())
    }
}

fn as_bytes_slice<T>(vals: &[T]) -> &[u8] {
    unsafe { core::slice::from_raw_parts(vals.as_ptr().cast::<u8>(), core::mem::size_of_val(vals)) }
}

fn bootinfo_lite_cap_count(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < size_of::<ExoAbiHeaderV1>() {
        return None;
    }
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const ExoAbiHeaderV1) };
    if header.magic != abi::version::EXO_ABI_MAGIC {
        return None;
    }
    let header_len = header.header_len as usize;
    if header_len >= bytes.len() {
        return None;
    }
    let payload_len = bytes.len().saturating_sub(header_len);
    let iter = unsafe { BootRecordIter::new(bytes.as_ptr().add(header_len), payload_len) };
    for rec in iter {
        if rec.header.record_type == BOOTREC_CAP_ARRAY {
            return Some(rec.payload.len() / size_of::<Capability>());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::spawn_policy;

    // Host byte/ledger fixtures exercise the real preparation and create
    // callback path. They do not mint resources or establish guest authority.
    #[cfg(not(feature = "input-bootstrap-export"))]
    fn display_export_creation_publication(
        target: Option<BootInfoLiteTargetV1>,
        bytes: Vec<u8>,
    ) -> Mutex<BootInfoLitePublicationV1> {
        let state = |bytes: Vec<u8>| BootInfoLiteState {
            sig: compute_signature(&bytes).unwrap(),
            bytes,
        };
        let exact_service_projections = target
            .map(|target| {
                vec![BootInfoLiteProjectionV1 {
                    target,
                    state: state(bytes.clone()),
                    delivery: capability_delivery::new_ledger(),
                    readonly_sources: Vec::new(),
                }]
            })
            .unwrap_or_default();
        Mutex::new(BootInfoLitePublicationV1::Ready(BootInfoLiteBundle {
            exact_service_projections,
            minimal_template: state(bytes),
            native_resources: None,
        }))
    }

    #[cfg(not(feature = "input-bootstrap-export"))]
    fn set_initial_image_export_feature(bytes: &mut [u8], advertised: bool) {
        let offset = size_of::<ExoAbiHeaderV1>();
        let mut features = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        features &= !abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1;
        if advertised {
            features |= abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1;
        }
        bytes[offset..offset + 8].copy_from_slice(&features.to_le_bytes());
    }

    #[test]
    fn input_export_policy_is_disjoint_and_missing_mechanism_never_falls_back() {
        for input in [false, true] {
            let d =
                initial_export_request_for_role(BootInfoLiteRoleV1::Display, true, input).unwrap();
            let g = initial_export_request_for_role(BootInfoLiteRoleV1::Diagnostics, true, input)
                .unwrap();
            if input {
                assert!(d.is_none());
                assert_eq!(g, Some(libos_common::input_bootstrap_export::request()));
            } else {
                assert_eq!(
                    d,
                    Some(libos_common::artifact_stream::display_initial_image_export_request_v1())
                );
                assert!(g.is_none());
            }
        }
        assert!(
            initial_export_request_for_role(BootInfoLiteRoleV1::Diagnostics, false, true).is_err()
        );
        assert!(
            initial_export_request_for_role(BootInfoLiteRoleV1::Display, false, false)
                .unwrap()
                .is_none()
        );
    }
    #[cfg(not(feature = "input-bootstrap-export"))]
    #[test]
    fn initial_export_selects_only_advertised_exact_display_at_real_create_callback() {
        let display = BootInfoLiteTargetV1::display(spawn_policy::DISPLAYOS_PID);
        for advertised in [false, true] {
            for target in [
                None,
                Some(display),
                Some(BootInfoLiteTargetV1::storage(spawn_policy::STORAGEOS_PID)),
                Some(BootInfoLiteTargetV1::network(spawn_policy::NETWORKOS_PID)),
                Some(BootInfoLiteTargetV1::diagnostics(
                    spawn_policy::DIAGNOSTICSOS_PID,
                )),
            ] {
                let mut bytes = if target
                    .is_some_and(|target| target.role == BootInfoLiteRoleV1::Diagnostics)
                {
                    let (telemetry, log) = diagnostics_fixture_ranges();
                    diagnostics_projection_fixture(
                        &diagnostics_fixture_caps(),
                        Some(telemetry),
                        Some(log),
                    )
                } else {
                    diagnostics_projection_fixture(&[], None, None)
                };
                set_initial_image_export_feature(&mut bytes, advertised);
                let original = bytes.clone();
                let publication = display_export_creation_publication(target, bytes);
                let selection = target
                    .map(BootInfoCreationTargetV1::ExactReserved)
                    .unwrap_or(BootInfoCreationTargetV1::DynamicMinimal);
                let prepared =
                    prepare_for_creation_from(&publication, selection, None, &[]).unwrap();
                let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
                if let Some(target) = target {
                    plan.select_bootstrap_reserved_target(target.target_pid)
                        .unwrap();
                }
                prepared
                    .bind_plan(&mut plan)
                    .unwrap()
                    .create_with(&plan, |image| {
                        let expected = (advertised && target == Some(display)).then(
                            libos_common::artifact_stream::display_initial_image_export_request_v1,
                        );
                        assert_eq!(image.initial_export(), expected.as_ref());
                        assert_eq!(image.as_bytes(), original);
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }

    #[test]
    #[cfg(not(feature = "input-bootstrap-export"))]
    fn advertised_export_constructor_failure_does_not_omit_export_or_consume_delivery() {
        let mut bytes = diagnostics_projection_fixture(&[], None, None);
        // Remove the empty CAP_ARRAY: valid ordinary base, invalid export base.
        assert_eq!(
            u16::from_le_bytes(bytes[32..34].try_into().unwrap()),
            BOOTREC_CAP_ARRAY
        );
        bytes.drain(32..40);
        let length = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&length.to_le_bytes());
        set_initial_image_export_feature(&mut bytes, true);
        assert!(abi::proc::validate_initial_image_base_bootinfo_v2(
            &bytes, false
        ));
        assert!(!abi::proc::validate_initial_image_base_bootinfo_v2(
            &bytes, true
        ));
        let display = BootInfoLiteTargetV1::display(spawn_policy::DISPLAYOS_PID);
        let publication = display_export_creation_publication(Some(display), bytes.clone());
        assert!(matches!(
            prepare_for_creation_from(
                &publication,
                BootInfoCreationTargetV1::ExactReserved(display),
                None,
                &[]
            ),
            Err(libos_common::Error::InvalidArgument)
        ));
        let guard = publication.lock();
        let projection = &guard.ready().unwrap().exact_service_projections[0];
        assert_eq!(projection.state.bytes, bytes);
        assert!(capability_delivery::is_available(&projection.delivery));
    }

    #[test]
    #[cfg(not(feature = "input-bootstrap-export"))]
    fn display_export_create_failure_retains_request_and_does_not_retry_without_export() {
        let mut bytes = diagnostics_projection_fixture(&[], None, None);
        set_initial_image_export_feature(&mut bytes, true);
        let display = BootInfoLiteTargetV1::display(spawn_policy::DISPLAYOS_PID);
        let target = BootInfoCreationTargetV1::ExactReserved(display);
        let publication = display_export_creation_publication(Some(display), bytes);
        let prepared = prepare_for_creation_from(&publication, target, None, &[]).unwrap();
        let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(display.target_pid)
            .unwrap();
        let mut calls = 0;
        let result: libos_common::Result<()> =
            prepared
                .bind_plan(&mut plan)
                .unwrap()
                .create_with(&plan, |image| {
                    calls += 1;
                    assert_eq!(
                        image.initial_export(),
                        Some(
                            &libos_common::artifact_stream::display_initial_image_export_request_v1(
                            )
                        )
                    );
                    Err(libos_common::Error::IOError)
                });
        assert_eq!(result, Err(libos_common::Error::IOError));
        assert_eq!(calls, 1);
        assert!(matches!(
            prepare_for_creation_from(&publication, target, None, &[]),
            Err(libos_common::Error::PermissionDenied)
        ));
    }

    #[test]
    fn consumed_target_projection_cannot_be_prepared_again_or_donate_other_target_dma() {
        let words = resource_bootinfo_fixture(true);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        let display = BootInfoLiteTargetV1::display(2);
        let storage = BootInfoLiteTargetV1::storage(3);
        let publication = Mutex::new(BootInfoLitePublicationV1::Ready(
            build_bootinfo_lite_bundle(boot, &[display, storage]).unwrap(),
        ));
        let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(2).unwrap();
        let prepared = prepare_for_creation_from(
            &publication,
            BootInfoCreationTargetV1::ExactReserved(display),
            None,
            &[],
        )
        .unwrap();
        let planned = prepared.bind_plan(&mut plan).unwrap();
        assert!(
            !plan
                .capabilities()
                .iter()
                .any(|grant| grant.capability.res_id == 0x200)
        );
        assert_eq!(
            plan.capabilities()
                .iter()
                .map(|grant| grant.capability.res_id)
                .collect::<Vec<_>>(),
            [0x300, 0x301]
        );
        planned.create_with(&plan, |_| Ok(())).unwrap();
        assert!(
            prepare_for_creation_from(
                &publication,
                BootInfoCreationTargetV1::ExactReserved(display),
                None,
                &[]
            )
            .is_err()
        );
        assert!(
            prepare_for_creation_from(
                &publication,
                BootInfoCreationTargetV1::ExactReserved(storage),
                None,
                &[]
            )
            .is_ok()
        );
    }

    fn diagnostics_projection_fixture(
        caps: &[Capability],
        telemetry: Option<BootCapRangeV1>,
        log: Option<BootCapRangeV1>,
    ) -> Vec<u8> {
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: 32,
            arch_id: abi::version::EXO_ABI_ARCH_AARCH64,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv: abi::version::EXO_ABI_CALLCONV_AAPCS64,
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: 0,
        };
        let mut bytes = encode_bootinfo_header(&header).to_vec();
        bytes.extend_from_slice(
            &abi::version::exo_abi_feature_word_for_arch(header.arch_id).to_le_bytes(),
        );
        push_record(&mut bytes, BOOTREC_CAP_ARRAY, as_bytes_slice(caps));
        for (kind, range) in [
            (BOOTREC_TELEMETRY_RING_CAPS, telemetry),
            (BOOTREC_LOG_RING_CAPS, log),
        ] {
            if let Some(range) = range {
                push_record(&mut bytes, kind, as_bytes(&range));
            }
        }
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        let length = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&length.to_le_bytes());
        bytes
    }

    fn diagnostics_fixture_caps() -> Vec<Capability> {
        let count = libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT
            + libos_common::log_ring::LOG_RING_PAGE_COUNT;
        (0..count as u32)
            .map(|index| Capability {
                res_id: 0x1000 + index,
                rights: libos_common::telemetry_ring::TELEMETRY_RING_RIGHTS_BITS,
                mac: 1 + u64::from(index),
            })
            .collect()
    }

    fn diagnostics_fixture_ranges() -> (BootCapRangeV1, BootCapRangeV1) {
        let telemetry_pages = libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT as u32;
        (
            BootCapRangeV1 {
                offset: 0,
                count: telemetry_pages,
            },
            BootCapRangeV1 {
                offset: telemetry_pages,
                count: libos_common::log_ring::LOG_RING_PAGE_COUNT as u32,
            },
        )
    }

    fn diagnostics_publication(bytes: Vec<u8>) -> Mutex<BootInfoLitePublicationV1> {
        let empty = diagnostics_projection_fixture(&[], None, None);
        let state = |bytes: Vec<u8>| BootInfoLiteState {
            sig: compute_signature(&bytes).unwrap(),
            bytes,
        };
        Mutex::new(BootInfoLitePublicationV1::Ready(BootInfoLiteBundle {
            native_resources: None,
            exact_service_projections: vec![
                BootInfoLiteProjectionV1 {
                    target: BootInfoLiteTargetV1::diagnostics(spawn_policy::DIAGNOSTICSOS_PID),
                    state: state(bytes),
                    delivery: capability_delivery::new_ledger(),
                    readonly_sources: Vec::new(),
                },
                BootInfoLiteProjectionV1 {
                    target: BootInfoLiteTargetV1::storage(spawn_policy::STORAGEOS_PID),
                    state: state(empty.clone()),
                    delivery: capability_delivery::new_ledger(),
                    readonly_sources: Vec::new(),
                },
            ],
            minimal_template: state(empty),
        }))
    }

    #[test]
    fn diagnostics_required_rings_accept_exact_tlv_and_unaligned_byte_storage() {
        let caps = diagnostics_fixture_caps();
        let (telemetry, log) = diagnostics_fixture_ranges();
        let bytes = diagnostics_projection_fixture(&caps, Some(telemetry), Some(log));
        assert_eq!(diagnostics_ring_rejection(&bytes), Ok(None));
        let mut unaligned = vec![0u8; bytes.len() + 1];
        unaligned[1..].copy_from_slice(&bytes);
        assert_eq!(diagnostics_ring_rejection(&unaligned[1..]), Ok(None));
    }

    #[test]
    fn diagnostics_required_rings_never_discover_missing_tlv_by_rights_scan() {
        let caps = diagnostics_fixture_caps();
        let (telemetry, log) = diagnostics_fixture_ranges();
        for (telemetry, log, expected) in [
            (
                None,
                Some(log),
                DiagnosticsRingRejectionV1::TelemetryMissing,
            ),
            (
                Some(telemetry),
                None,
                DiagnosticsRingRejectionV1::LogMissing,
            ),
            (
                Some(BootCapRangeV1 {
                    offset: 0,
                    count: telemetry.count - 1,
                }),
                Some(log),
                DiagnosticsRingRejectionV1::TelemetryMissing,
            ),
            (
                Some(telemetry),
                Some(BootCapRangeV1 {
                    offset: log.offset,
                    count: log.count - 1,
                }),
                DiagnosticsRingRejectionV1::LogMissing,
            ),
        ] {
            let bytes = diagnostics_projection_fixture(&caps, telemetry, log);
            assert_eq!(diagnostics_ring_rejection(&bytes), Ok(Some(expected)));
        }
        let empty = diagnostics_projection_fixture(&[], Some(telemetry), Some(log));
        assert_eq!(
            diagnostics_ring_rejection(&empty),
            Ok(Some(DiagnosticsRingRejectionV1::TelemetryInvalid))
        );
    }

    #[test]
    fn diagnostics_required_rings_reject_wrong_tokens_and_overlapping_resources() {
        let caps = diagnostics_fixture_caps();
        let (telemetry, log) = diagnostics_fixture_ranges();
        for (index, expected) in [
            (0, DiagnosticsRingRejectionV1::TelemetryInvalid),
            (log.offset as usize, DiagnosticsRingRejectionV1::LogInvalid),
        ] {
            for mutation in 0..5 {
                let mut changed = caps.clone();
                match mutation {
                    0 => changed[index].rights |= Rights::M.bits(),
                    1 => changed[index].res_id |= 1 << 28,
                    2 => changed[index].mac = 0,
                    3 => changed[index + 1].res_id += 10,
                    _ => changed[index].rights &= !Rights::D.bits(),
                }
                let bytes = diagnostics_projection_fixture(&changed, Some(telemetry), Some(log));
                assert_eq!(diagnostics_ring_rejection(&bytes), Ok(Some(expected)));
            }
        }
        let alias = BootCapRangeV1 {
            offset: 0,
            count: log.count,
        };
        let bytes = diagnostics_projection_fixture(&caps, Some(telemetry), Some(alias));
        assert_eq!(
            diagnostics_ring_rejection(&bytes),
            Ok(Some(DiagnosticsRingRejectionV1::RingsOverlap))
        );
        let mut aliases = caps.clone();
        for cap in aliases
            .iter_mut()
            .skip(log.offset as usize)
            .take(log.count as usize)
        {
            cap.res_id -= log.offset;
        }
        let bytes = diagnostics_projection_fixture(&aliases, Some(telemetry), Some(log));
        assert_eq!(
            diagnostics_ring_rejection(&bytes),
            Ok(Some(DiagnosticsRingRejectionV1::RingsOverlap))
        );
    }

    #[test]
    fn diagnostics_required_rings_reject_malformed_duplicate_and_bad_wire_alignment() {
        let (telemetry, log) = diagnostics_fixture_ranges();
        let bytes =
            diagnostics_projection_fixture(&diagnostics_fixture_caps(), Some(telemetry), Some(log));
        for mutation in 0..4 {
            let mut changed = bytes.clone();
            match mutation {
                0 => changed[8..10].copy_from_slice(&31u16.to_le_bytes()),
                1 => changed[20..24].copy_from_slice(&32u32.to_le_bytes()),
                2 => changed[34..36].copy_from_slice(&2u16.to_le_bytes()),
                _ => {
                    changed.truncate(changed.len() - record_total_len(0));
                    push_record(&mut changed, BOOTREC_LOG_RING_CAPS, as_bytes(&log));
                    push_record(&mut changed, abi::bootinfo::BOOTREC_END, &[]);
                    let length = changed.len() as u32;
                    changed[20..24].copy_from_slice(&length.to_le_bytes());
                }
            }
            assert_eq!(
                diagnostics_ring_rejection(&changed),
                Err(BootInfoLiteError::BadLayout)
            );
        }
    }

    #[test]
    fn diagnostics_preflight_and_common_creation_reject_without_consuming_delivery() {
        let bytes = diagnostics_projection_fixture(&[], None, None);
        let expected_digest = compute_signature(&bytes).unwrap().digest;
        let publication = diagnostics_publication(bytes.clone());
        let target = BootInfoLiteTargetV1::diagnostics(spawn_policy::DIAGNOSTICSOS_PID);
        for _ in 0..3 {
            let rejected = preflight_diagnostics_bootstrap_from(&publication, target)
                .unwrap()
                .unwrap();
            assert_eq!(rejected.target_pid, spawn_policy::DIAGNOSTICSOS_PID);
            assert_eq!(rejected.projection_digest, expected_digest);
            assert_eq!(
                rejected.reason,
                DiagnosticsRingRejectionV1::TelemetryMissing
            );
            assert!(matches!(
                prepare_for_creation_from(
                    &publication,
                    BootInfoCreationTargetV1::ExactReserved(target),
                    None,
                    &[]
                ),
                Err(libos_common::Error::NotFound)
            ));
            let guard = publication.lock();
            let bundle = guard.ready().unwrap();
            assert_eq!(bundle.exact_service_projections[0].state.bytes, bytes);
            assert!(capability_delivery::is_available(
                &bundle.exact_service_projections[0].delivery
            ));
            assert!(capability_delivery::is_available(
                &bundle.exact_service_projections[1].delivery
            ));
        }
        let storage = BootInfoLiteTargetV1::storage(spawn_policy::STORAGEOS_PID);
        assert_eq!(
            preflight_diagnostics_bootstrap_from(&publication, storage),
            Ok(None)
        );
        assert!(
            prepare_for_creation_from(
                &publication,
                BootInfoCreationTargetV1::ExactReserved(storage),
                None,
                &[]
            )
            .is_ok()
        );
    }

    #[test]
    fn diagnostics_preflight_cache_identity_and_started_delivery_fail_globally() {
        let target = BootInfoLiteTargetV1::diagnostics(spawn_policy::DIAGNOSTICSOS_PID);
        for mutation in 0..3 {
            let publication =
                diagnostics_publication(diagnostics_projection_fixture(&[], None, None));
            {
                let mut guard = publication.lock();
                let BootInfoLitePublicationV1::Ready(bundle) = &mut *guard else {
                    panic!("fixture")
                };
                let projection = &mut bundle.exact_service_projections[0];
                match mutation {
                    0 => projection.state.sig.digest[0] ^= 1,
                    1 => projection.state.sig.bytes += 1,
                    _ => {
                        *projection.delivery.lock() = capability_delivery::DeliveryState::Started {
                            _plan_digest: abi::proof::Digest256::zero(),
                        }
                    }
                }
            }
            assert_eq!(
                preflight_diagnostics_bootstrap_from(&publication, target),
                Err(BootInfoLiteError::BadLayout)
            );
        }
        let publication = diagnostics_publication(diagnostics_projection_fixture(&[], None, None));
        assert_eq!(
            preflight_diagnostics_bootstrap_from(
                &publication,
                BootInfoLiteTargetV1::diagnostics(2)
            ),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn diagnostics_rejection_retains_native_owner_and_other_started_delivery() {
        #[repr(align(8))]
        struct AlignedBoot([u8; 64]);
        let root_bytes = diagnostics_projection_fixture(&[], None, None);
        let mut root_storage = AlignedBoot([0; 64]);
        root_storage.0[..root_bytes.len()].copy_from_slice(&root_bytes);
        // Fixed aligned storage, not a Vec-to-BootInfo reference conversion.
        let root = unsafe { BootInfo::from_ptr(root_storage.0.as_ptr()) }.unwrap();
        let target = BootInfoLiteTargetV1::diagnostics(spawn_policy::DIAGNOSTICSOS_PID);
        // Match the native bootstrap's product set. A Diagnostics-only owner
        // has no DMA grants and cannot pass the existing nonempty grant parser.
        let resource_targets = [
            BootInfoLiteTargetV1::storage(spawn_policy::STORAGEOS_PID),
            BootInfoLiteTargetV1::display(spawn_policy::DISPLAYOS_PID),
            BootInfoLiteTargetV1::network(spawn_policy::NETWORKOS_PID),
            target,
        ];
        let owner = native_resources::NativeResources::reserve(
            root,
            &resource_targets,
            spawn_policy::ORCHESTRATOROS_PID,
            None,
            None,
        )
        .unwrap();
        let next = core::cell::Cell::new(0x20000u32);
        owner
            .prepare_with(
                |count, _| {
                    let first = next.get();
                    next.set(first + count as u32);
                    first as isize
                },
                |res_id, rights, receipt| {
                    *receipt = abi::capability::ClaimReceiptV1::new(
                        Capability {
                            res_id,
                            rights,
                            mac: u64::from(res_id) + 1,
                        },
                        abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller,
                    );
                    0
                },
            )
            .unwrap();
        let source = owner.source().unwrap();
        let source_digest =
            boot_dma_capability_digest(unsafe { source.boot_info().unwrap().cap_array() });
        let publication = diagnostics_publication(root_bytes);
        let other_digest = abi::proof::Digest256::from_bytes([0x71; 32]);
        {
            let mut guard = publication.lock();
            let BootInfoLitePublicationV1::Ready(bundle) = &mut *guard else {
                panic!("fixture")
            };
            bundle.native_resources = Some(Arc::clone(&owner));
            *bundle.exact_service_projections[1].delivery.lock() =
                capability_delivery::DeliveryState::Started {
                    _plan_digest: other_digest,
                };
        }
        let owner_count = Arc::strong_count(&owner);
        for _ in 0..3 {
            assert!(
                preflight_diagnostics_bootstrap_from(&publication, target)
                    .unwrap()
                    .is_some()
            );
            let guard = publication.lock();
            let bundle = guard.ready().unwrap();
            assert!(Arc::ptr_eq(
                bundle.native_resources.as_ref().unwrap(),
                &owner
            ));
            assert_eq!(Arc::strong_count(&owner), owner_count);
            assert!(capability_delivery::is_available(
                &bundle.exact_service_projections[0].delivery
            ));
            assert!(
                matches!(*bundle.exact_service_projections[1].delivery.lock(),
                capability_delivery::DeliveryState::Started { _plan_digest } if _plan_digest == other_digest)
            );
            assert!(Arc::ptr_eq(&owner.source().unwrap(), &source));
            assert_eq!(
                boot_dma_capability_digest(unsafe { source.boot_info().unwrap().cap_array() }),
                source_digest
            );
        }
    }

    #[test]
    fn diagnostics_valid_projection_reaches_creation_only_after_plan_binding() {
        let (telemetry, log) = diagnostics_fixture_ranges();
        let publication = diagnostics_publication(diagnostics_projection_fixture(
            &diagnostics_fixture_caps(),
            Some(telemetry),
            Some(log),
        ));
        let target = BootInfoLiteTargetV1::diagnostics(spawn_policy::DIAGNOSTICSOS_PID);
        assert_eq!(
            preflight_diagnostics_bootstrap_from(&publication, target),
            Ok(None)
        );
        let prepared = prepare_for_creation_from(
            &publication,
            BootInfoCreationTargetV1::ExactReserved(target),
            None,
            &[],
        )
        .unwrap();
        let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(spawn_policy::DIAGNOSTICSOS_PID)
            .unwrap();
        let grant_plan = prepared.bind_plan(&mut plan).unwrap();
        assert_eq!(plan.len(), (telemetry.count + log.count) as usize);
        let calls = core::cell::Cell::new(0);
        let result: libos_common::Result<()> = grant_plan.create_with(&plan, |_| {
            calls.set(calls.get() + 1);
            Err(libos_common::Error::IOError)
        });
        assert_eq!(result, Err(libos_common::Error::IOError));
        assert_eq!(calls.get(), 1);
        assert_eq!(
            preflight_diagnostics_bootstrap_from(&publication, target),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn fixed_service_projection_requires_canonical_exact_pid() {
        assert!(
            BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID).is_valid()
        );
        assert!(
            BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID).is_valid()
        );
        assert!(
            !BootInfoLiteTargetV1::display(libos_common::spawn_policy::STORAGEOS_PID).is_valid()
        );
        assert!(
            !BootInfoLiteTargetV1::network(
                libos_common::spawn_policy::NETWORKOS_PID | (1 << abi::proc::PID_INDEX_BITS_V1)
            )
            .is_valid()
        );
    }

    #[test]
    fn bootinfo_header_wire_encoding_never_emits_rust_padding() {
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: 1,
            abi_minor: 0x1234,
            header_len: 32,
            arch_id: 2,
            endian: 1,
            ptr_width: 64,
            callconv: 2,
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: 0x89ab_cdef,
        };
        assert_eq!(
            encode_bootinfo_header(&header),
            [
                0x49, 0x42, 0x41, 0x4b, 1, 0, 0x34, 0x12, 32, 0, 2, 1, 64, 2, 1, 0, 0, 0, 0, 0,
                0xef, 0xcd, 0xab, 0x89,
            ]
        );
    }

    #[test]
    fn owned_creation_snapshot_binds_mounts_and_rejects_tampered_cache() {
        // Only this test mutates the private cache. No production evidence is created.
        let mut blob = vec![0u8; 40];
        blob[0..4].copy_from_slice(&abi::version::EXO_ABI_MAGIC.to_le_bytes());
        blob[4..6].copy_from_slice(&abi::version::EXO_ABI_MAJOR.to_le_bytes());
        blob[6..8].copy_from_slice(&abi::version::EXO_ABI_MINOR.to_le_bytes());
        blob[8..10].copy_from_slice(&32u16.to_le_bytes());
        blob[10..14].copy_from_slice(&[2, 1, 64, 2]);
        blob[14..16].copy_from_slice(&1u16.to_le_bytes());
        // Updating length must also preserve opaque, already committed padding.
        blob[18..20].copy_from_slice(&[0xa5, 0x5a]);
        blob[20..24].copy_from_slice(&40u32.to_le_bytes());
        blob[32..34].copy_from_slice(&abi::bootinfo::BOOTREC_END.to_le_bytes());
        blob[34..36].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
        *BOOTINFO_LITE.lock() = BootInfoLitePublicationV1::Ready(BootInfoLiteBundle {
            native_resources: None,
            exact_service_projections: vec![BootInfoLiteProjectionV1 {
                target: BootInfoLiteTargetV1::display(2),
                delivery: capability_delivery::new_ledger(),
                readonly_sources: Vec::new(),
                state: BootInfoLiteState {
                    bytes: blob.clone(),
                    sig: compute_signature(&blob).unwrap(),
                },
            }],
            minimal_template: BootInfoLiteState {
                bytes: blob.clone(),
                sig: compute_signature(&blob).unwrap(),
            },
        });
        let plain =
            prepare_for_creation(BootInfoCreationTargetV1::DynamicMinimal, None, &[]).unwrap();
        let mounts = [BootInfoMount {
            kind: 1,
            flags: 0,
            source: "test-source",
            target: "/workspace",
            fstype: "tmpfs",
            options: "rw",
        }];
        let mounted = prepare_for_creation(
            BootInfoCreationTargetV1::DynamicMinimal,
            Some(BootInfoRootFs {
                kind: 1,
                flags: 0,
                source: "test-root",
                options: "ro",
            }),
            &mounts,
        )
        .unwrap();
        abi::bootinfo::validate_bootinfo_blob_structure_v1(mounted.as_bytes()).unwrap();
        assert_ne!(
            abi::bootinfo::bootinfo_content_digest_v1(plain.as_bytes()),
            abi::bootinfo::bootinfo_content_digest_v1(mounted.as_bytes())
        );
        let records: Vec<_> = unsafe {
            BootRecordIter::new(
                mounted.as_bytes().as_ptr().add(32),
                mounted.as_bytes().len() - 32,
            )
        }
        .collect();
        assert!(
            records
                .iter()
                .any(|record| record.header.record_type == BOOTREC_ROOTFS)
        );
        assert!(
            records
                .iter()
                .any(|record| record.header.record_type == BOOTREC_MOUNT_TABLE)
        );
        assert!(
            prepare_for_creation(
                BootInfoCreationTargetV1::ExactReserved(BootInfoLiteTargetV1::display(2)),
                None,
                &[]
            )
            .is_ok()
        );
        assert!(
            prepare_for_creation(
                BootInfoCreationTargetV1::ExactReserved(BootInfoLiteTargetV1::display(3)),
                None,
                &[]
            )
            .is_err()
        );
        if let BootInfoLitePublicationV1::Ready(bundle) = &mut *BOOTINFO_LITE.lock() {
            bundle.minimal_template.bytes[0] ^= 1;
        } else {
            panic!("test cache was not ready");
        }
        assert_eq!(plain.as_bytes(), blob.as_slice());
        assert!(prepare_for_creation(BootInfoCreationTargetV1::DynamicMinimal, None, &[]).is_err());
        *BOOTINFO_LITE.lock() = BootInfoLitePublicationV1::Empty;
        assert!(prepare_for_creation(BootInfoCreationTargetV1::DynamicMinimal, None, &[]).is_err());

        let words = resource_bootinfo_fixture(false);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let display = BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID);
        init_for_targets(boot, &[storage]).unwrap();
        let target = BootInfoCreationTargetV1::ExactReserved(storage);
        let before = prepare_for_creation(target, None, &[]).unwrap();
        // A different topology cannot replace a published snapshot, even when
        // its producer would fail later. No unselected target is published.
        assert_eq!(
            init_for_targets(boot, &[storage, display]),
            Err(BootInfoLiteError::AlreadyInitialized)
        );
        assert_eq!(
            prepare_for_creation(target, None, &[]).unwrap().as_bytes(),
            before.as_bytes()
        );
        assert!(
            prepare_for_creation(BootInfoCreationTargetV1::ExactReserved(display), None, &[])
                .is_err()
        );
        *BOOTINFO_LITE.lock() = BootInfoLitePublicationV1::Empty;
    }

    #[test]
    fn publication_admits_one_producer_and_preserves_the_ready_snapshot() {
        let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
        let words = resource_bootinfo_fixture(false);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let mut calls = 0;
        publish_bootinfo_lite_once(&publication, || {
            calls += 1;
            assert!(matches!(
                publication.lock().ready(),
                Err(libos_common::Error::WouldBlock)
            ));
            assert_eq!(
                publish_bootinfo_lite_once(&publication, || panic!("reentrant producer")),
                Err(BootInfoLiteError::PreparationInProgress)
            );
            build_bootinfo_lite_bundle(boot, &[storage])
        })
        .unwrap();
        let digest = publication
            .lock()
            .ready()
            .unwrap()
            .minimal_template
            .sig
            .digest;
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || {
                calls += 1;
                build_bootinfo_lite_bundle(boot, &[storage])
            }),
            Err(BootInfoLiteError::AlreadyInitialized)
        );
        assert_eq!(calls, 1);
        assert_eq!(
            publication
                .lock()
                .ready()
                .unwrap()
                .minimal_template
                .sig
                .digest,
            digest
        );
    }

    #[test]
    fn publication_failure_is_sticky_and_never_exposes_a_partial_bundle() {
        let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
        let words = resource_bootinfo_fixture(false);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let display = BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID);
        // Storage builds, then Display fails on a missing required ring.
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || {
                build_bootinfo_lite_bundle(boot, &[storage, display])
            }),
            Err(BootInfoLiteError::NotFound)
        );
        assert!(matches!(
            publication.lock().ready(),
            Err(libos_common::Error::IOError)
        ));
        // A now-smaller selection must not turn that failed execution into a
        // successful second preparation in the same process generation.
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || panic!("failed producer retried")),
            Err(BootInfoLiteError::NotFound)
        );
    }

    #[test]
    fn interrupted_publication_keeps_preparing_and_denies_reentry() {
        let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ =
                    publish_bootinfo_lite_once(&publication, || panic!("test-only interruption"));
            }))
            .is_err()
        );
        assert!(matches!(
            publication.lock().ready(),
            Err(libos_common::Error::WouldBlock)
        ));
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || panic!("interrupted producer retried")),
            Err(BootInfoLiteError::PreparationInProgress)
        );
    }

    fn test_cap(pfn: u32, mac: u64) -> Capability {
        Capability {
            res_id: ResId::make(0, pfn).0,
            rights: (Rights::R | Rights::W | Rights::M | Rights::D).bits(),
            mac,
        }
    }

    fn test_grant(owner_pid: u32, offset: u32, count: u32) -> BootDmaPoolGrantV1 {
        BootDmaPoolGrantV1 {
            owner_pid,
            generation: 7,
            offset,
            count,
            ..BootDmaPoolGrantV1::default()
        }
    }

    // Test-only BootInfo bytes, not capability custody or guest evidence. The
    // parser independently checks the complete typed record and its digests.
    fn resource_bootinfo_fixture(with_display_spawn: bool) -> Vec<u64> {
        let cap = test_cap(0x200, 0x31);
        let owner = libos_common::spawn_policy::STORAGEOS_PID;
        let mut grant = test_grant(owner, 0, 1);
        grant.generation = abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1;
        grant.capability_digest = boot_dma_capability_digest(&[cap]);
        grant.grant_id = boot_dma_grant_id(owner, grant.generation, 0, 1, grant.capability_digest);
        let digest = boot_dma_pool_canonical_digest(&[grant]);
        let arch_id = if cfg!(target_arch = "aarch64") {
            abi::version::EXO_ABI_ARCH_AARCH64
        } else {
            abi::version::EXO_ABI_ARCH_X86_64
        };
        let grantor = libos_common::spawn_policy::ORCHESTRATOROS_PID;
        let dma = BootDmaPoolGrantsHeaderV1 {
            schema_version: BOOT_DMA_POOL_GRANT_SCHEMA_V1,
            entry_size: size_of::<BootDmaPoolGrantV1>() as u16,
            entry_count: 1,
            reserved0: 0,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            arch_id,
            reserved1: [0; 3],
            grantor_pid: grantor,
            reserved2: 0,
            record_identity: boot_dma_pool_record_identity(
                abi::version::EXO_ABI_MAJOR,
                abi::version::EXO_ABI_MINOR,
                arch_id,
                grantor,
                digest,
            ),
            canonical_digest: digest,
        };
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: 32,
            arch_id,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv: if cfg!(target_arch = "aarch64") {
                abi::version::EXO_ABI_CALLCONV_AAPCS64
            } else {
                abi::version::EXO_ABI_CALLCONV_SYSV64
            },
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: 0,
        };
        let mut bytes = encode_bootinfo_header(&header).to_vec();
        // Existing projection tests exercise the non-advertising boot-grant
        // consumer. Allocator-advertising inputs are covered separately below.
        let features = abi::version::exo_abi_feature_word_for_arch(arch_id)
            & !abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1;
        bytes.extend_from_slice(&features.to_le_bytes());
        let caps = if with_display_spawn {
            vec![cap, test_cap(0x300, 0x32), test_cap(0x301, 0x33)]
        } else {
            vec![cap]
        };
        push_record(&mut bytes, BOOTREC_CAP_ARRAY, as_bytes_slice(&caps));
        let mut payload = as_bytes(&dma).to_vec();
        payload.extend_from_slice(as_bytes(&grant));
        push_record(&mut bytes, BOOTREC_DMA_POOL_GRANTS, &payload);
        if with_display_spawn {
            push_record(
                &mut bytes,
                BOOTREC_SPAWN_RING_CAPS,
                as_bytes(&BootSpawnRingCapsV1 {
                    req: BootCapRangeV1 {
                        offset: 1,
                        count: 1,
                    },
                    resp: BootCapRangeV1 {
                        offset: 2,
                        count: 1,
                    },
                }),
            );
        }
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        let length = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&length.to_le_bytes());
        abi::bootinfo::validate_bootinfo_blob_structure_v1(&bytes).unwrap();
        bytes
            .chunks_exact(8)
            .map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap()))
            .collect()
    }

    // A control-only projection input, optionally retaining a well-formed old
    // DMA record. These bytes do not establish resource ownership or readiness.
    fn storage_projection_fixture(advertises_ram: bool, dma: bool, alias: bool) -> Vec<u64> {
        let source = resource_bootinfo_fixture(false);
        let source_bytes = as_bytes_slice(&source);
        let mut bytes = source_bytes[..32].to_vec();
        let mut features = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
        features &= !abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1;
        if advertises_ram {
            features |= abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1;
        }
        bytes[24..32].copy_from_slice(&features.to_le_bytes());
        let old_dma = test_cap(0x200, 0x31);
        let control = Capability {
            res_id: ResId::make(0, 0x400).0,
            rights: (Rights::R | Rights::W | Rights::M | Rights::S).bits(),
            mac: 0x51,
        };
        let caps = [old_dma, if alias { old_dma } else { control }];
        push_record(&mut bytes, BOOTREC_CAP_ARRAY, as_bytes_slice(&caps));
        if dma {
            for record in unsafe {
                BootRecordIter::new(source_bytes.as_ptr().add(32), source_bytes.len() - 32)
            } {
                if record.header.record_type == BOOTREC_DMA_POOL_GRANTS {
                    push_record(&mut bytes, BOOTREC_DMA_POOL_GRANTS, record.payload);
                }
            }
        }
        push_record(
            &mut bytes,
            BOOTREC_STORAGE_CAPS,
            as_bytes(&BootCapRangeV1 {
                offset: 1,
                count: 1,
            }),
        );
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        let length = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&length.to_le_bytes());
        abi::bootinfo::validate_bootinfo_blob_structure_v1(&bytes).unwrap();
        bytes
            .chunks_exact(8)
            .map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn projections_preserve_parent_features_instead_of_advertising_new_mechanisms() {
        let mut words = resource_bootinfo_fixture(true);
        words[3] = abi::version::EXO_ABI_FEATURE_BOOTINFO_TLV
            | abi::version::EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1;
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert!(boot.is_valid_tlv());
        let targets = [
            BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID),
            BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID),
            BootInfoLiteTargetV1::network(libos_common::spawn_policy::NETWORKOS_PID),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ];
        let bundle = build_bootinfo_lite_bundle(boot, &targets).unwrap();
        for bytes in bundle
            .exact_service_projections
            .iter()
            .map(|p| &p.state.bytes)
            .chain(core::iter::once(&bundle.minimal_template.bytes))
        {
            let projected = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
            assert!(projected.is_valid_tlv());
            assert_eq!(projected.abi_features(), boot.abi_features());
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn storage_allocator_projection_keeps_control_caps_without_parent_dma() {
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        for dma in [false, true] {
            let words = storage_projection_fixture(true, dma, false);
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
            assert!(boot.is_valid_tlv());
            let expected = unsafe { boot.storage_caps() };
            let bundle = build_bootinfo_lite_bundle(boot, &[storage]).unwrap();
            let bytes = &bundle.exact_service_projections[0].state.bytes;
            let projected = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
            assert!(projected.is_valid_tlv());
            assert_eq!(projected.abi_features(), boot.abi_features());
            assert_eq!(unsafe { projected.cap_array() }, expected);
            assert_eq!(unsafe { projected.storage_caps() }, expected);
            assert!(matches!(
                unsafe { projected.dma_pool_grants_view() },
                Err(libos_common::bootinfo::BootDmaPoolGrantError::MissingRecord)
            ));
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn storage_allocator_projection_rejects_dma_alias_in_required_control_range() {
        let words = storage_projection_fixture(true, true, true);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert!(boot.is_valid_tlv());
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        assert!(matches!(
            build_bootinfo_lite_bundle(boot, &[storage]),
            Err(BootInfoLiteError::BadLayout)
        ));
    }

    #[test]
    fn nonadvertising_storage_still_requires_and_projects_parent_dma() {
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        for dma in [false, true] {
            let words = storage_projection_fixture(false, dma, false);
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
            if !dma {
                assert!(matches!(
                    build_bootinfo_lite_bundle(boot, &[storage]),
                    Err(BootInfoLiteError::BadLayout)
                ));
                continue;
            }
            let bytes = build_bootinfo_lite(boot, storage).unwrap();
            let projected = unsafe { BootInfo::from_ptr(bytes.as_ptr()) }.unwrap();
            assert_eq!(projected.abi_features(), boot.abi_features());
            let grants = unsafe { projected.dma_pool_grants_view() }.unwrap();
            assert_eq!(grants.entries.len(), 1);
            assert_eq!(grants.entries[0].owner_pid, storage.target_pid);
            assert_eq!(unsafe { projected.cap_array() }.len(), 2);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn allocator_projection_does_not_hide_malformed_dma_or_relax_other_targets() {
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let mut words = storage_projection_fixture(true, true, false);
        let mac = 32 + size_of::<BootRecordHeader>() + core::mem::offset_of!(Capability, mac);
        words[mac / 8] ^= 1;
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert!(!boot.is_valid_tlv());
        assert!(build_bootinfo_lite_bundle(boot, &[storage]).is_err());

        let words = storage_projection_fixture(true, false, false);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        for other in [
            BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID),
            BootInfoLiteTargetV1::network(libos_common::spawn_policy::NETWORKOS_PID),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ] {
            let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
            assert!(matches!(
                publish_bootinfo_lite_once(&publication, || build_bootinfo_lite_bundle(
                    boot,
                    &[storage, other]
                )),
                Err(BootInfoLiteError::BadLayout)
            ));
            assert!(publication.lock().ready().is_err());
            assert!(matches!(
                publish_bootinfo_lite_once(&publication, || panic!("smaller selection retry")),
                Err(BootInfoLiteError::BadLayout)
            ));
        }
    }

    #[test]
    fn selected_resource_bundle_does_not_require_unselected_display_spawn_ring() {
        let words = resource_bootinfo_fixture(false);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        unsafe { boot.dma_pool_grants_view() }.expect("valid test-only DMA record");
        assert!(unsafe { boot.spawn_ring_caps() }.is_none());
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let expected = build_bootinfo_lite(boot, storage).unwrap();
        let bundle = build_bootinfo_lite_bundle(boot, &[storage])
            .expect("a Storage-only selection must not require the Display transport");
        assert_eq!(bundle.exact_service_projections.len(), 1);
        assert_eq!(bundle.exact_service_projections[0].target, storage);
        assert_eq!(bundle.exact_service_projections[0].state.bytes, expected);
        let projected = unsafe { BootInfo::from_ptr(expected.as_ptr()) }.unwrap();
        let grants = unsafe { projected.dma_pool_grants_view() }.unwrap();
        assert_eq!(grants.entries.len(), 1);
        assert_eq!(
            grants.entries[0].owner_pid,
            libos_common::spawn_policy::STORAGEOS_PID
        );
        assert_eq!(unsafe { projected.cap_array() }.len(), 1);
    }

    #[test]
    fn selected_resource_bundle_preserves_each_existing_projection_and_exact_order() {
        let words = resource_bootinfo_fixture(true);
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        let targets = [
            BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID),
            BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID),
            BootInfoLiteTargetV1::network(libos_common::spawn_policy::NETWORKOS_PID),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ];
        // The first two entries also cover the real native selection when the
        // existing Network/Diagnostics enable flags are off. No topology changes.
        for selected in [&targets[..2], &targets[..]] {
            let bundle = build_bootinfo_lite_bundle(boot, selected).unwrap();
            assert_eq!(bundle.exact_service_projections.len(), selected.len());
            for (projection, &target) in bundle.exact_service_projections.iter().zip(selected) {
                assert_eq!(projection.target, target);
                assert_eq!(
                    projection.state.bytes,
                    build_bootinfo_lite(boot, target).unwrap()
                );
                abi::bootinfo::validate_bootinfo_blob_structure_v1(&projection.state.bytes)
                    .unwrap();
            }
            assert_eq!(
                bundle.minimal_template.bytes,
                build_bootinfo_minimal(boot).unwrap()
            );
        }
    }

    #[test]
    fn selected_resource_bundle_rejects_invalid_targets_and_required_resource_faults() {
        let mut words = resource_bootinfo_fixture(false);
        let storage = BootInfoLiteTargetV1::storage(libos_common::spawn_policy::STORAGEOS_PID);
        let display = BootInfoLiteTargetV1::display(libos_common::spawn_policy::DISPLAYOS_PID);
        {
            let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
            for selected in [
                vec![],
                vec![storage, storage],
                vec![storage; 5],
                vec![BootInfoLiteTargetV1::storage(
                    libos_common::spawn_policy::DISPLAYOS_PID,
                )],
                vec![BootInfoLiteTargetV1::storage(
                    libos_common::spawn_policy::STORAGEOS_PID | (1 << abi::proc::PID_INDEX_BITS_V1),
                )],
            ] {
                assert!(matches!(
                    build_bootinfo_lite_bundle(boot, &selected),
                    Err(BootInfoLiteError::BadLayout)
                ));
            }
            // The exact selected Display retains its legacy-ring requirement.
            assert!(matches!(
                build_bootinfo_lite_bundle(boot, &[storage, display]),
                Err(BootInfoLiteError::NotFound)
            ));
        }
        // Corrupt a selected token without repairing its DMA digest. Selection
        // does not turn an invalid required resource into a successful bundle.
        let cap_mac_offset =
            32 + size_of::<BootRecordHeader>() + core::mem::offset_of!(Capability, mac);
        words[cap_mac_offset / 8] ^= 1;
        let boot = unsafe { BootInfo::from_ptr(words.as_ptr().cast()) }.unwrap();
        assert!(!boot.is_valid_tlv());
        assert!(matches!(
            unsafe { boot.dma_pool_grants_view() },
            Err(libos_common::bootinfo::BootDmaPoolGrantError::InvalidSchema)
        ));
        // cap_array() also fails closed on the malformed global DMA record, so
        // the existing projection reports NotFound before its later DMA read.
        assert!(matches!(
            build_bootinfo_lite_bundle(boot, &[storage]),
            Err(BootInfoLiteError::NotFound)
        ));
    }

    #[test]
    fn target_dma_projection_excludes_cross_service_grants_and_tokens() {
        let display_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let storage_pid = libos_common::spawn_policy::STORAGEOS_PID;
        let network_pid = libos_common::spawn_policy::NETWORKOS_PID;
        let source_caps = [
            test_cap(0x100, 0x10),
            test_cap(0x200, 0x20),
            test_cap(0x201, 0x21),
            test_cap(0x300, 0x30),
        ];
        let grants = [
            test_grant(storage_pid, 0, 1),
            test_grant(display_pid, 1, 2),
            test_grant(network_pid, 3, 1),
        ];
        let mut selected = vec![true; source_caps.len()];
        enforce_target_dma_caps(&source_caps, &grants, Some(display_pid), &mut selected)
            .expect("exact DMA owner");
        assert_eq!(selected, [false, true, true, false]);

        let mut map = vec![u32::MAX; source_caps.len()];
        let mut projected_caps = Vec::new();
        for (idx, cap) in source_caps.iter().copied().enumerate() {
            if selected[idx] {
                map[idx] = projected_caps.len() as u32;
                projected_caps.push(cap);
            }
        }
        let projected = project_target_dma_grants(&grants, display_pid, &map, &projected_caps)
            .expect("target projection");
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].owner_pid, display_pid);
        assert_eq!(projected[0].offset, 0);
        assert_eq!(projected[0].count, 2);
        assert_eq!(
            projected[0].capability_digest,
            boot_dma_capability_digest(&projected_caps)
        );
        assert_eq!(
            projected[0].grant_id,
            boot_dma_grant_id(
                display_pid,
                projected[0].generation,
                0,
                2,
                projected[0].capability_digest
            )
        );
        assert!(
            projected_caps
                .iter()
                .copied()
                .all(|cap| cap.mac != 0x10 && cap.mac != 0x30)
        );
    }

    #[test]
    fn target_dma_projection_rejects_missing_or_noncontiguous_target_caps() {
        let display_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let grants = [test_grant(display_pid, 1, 2)];
        let caps = [test_cap(0x200, 0x20)];
        assert_eq!(
            project_target_dma_grants(&grants, display_pid, &[u32::MAX, 0, u32::MAX], &caps),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn non_dma_projection_policy_removes_unrelated_service_authority() {
        let display = BootInfoProjectionPolicyV1::for_target(BootInfoLiteTargetV1::display(
            libos_common::spawn_policy::DISPLAYOS_PID,
        ));
        assert!(display.input && display.framebuffer && display.spawn);
        // DisplayOS is the storage.request_channel.v1 client; it never gets
        // network authority.
        assert!(display.storage && !display.net);

        let storage = BootInfoProjectionPolicyV1::for_target(BootInfoLiteTargetV1::storage(
            libos_common::spawn_policy::STORAGEOS_PID,
        ));
        assert!(storage.storage);
        assert!(!storage.input && !storage.net && !storage.spawn && !storage.framebuffer);

        let diagnostics = BootInfoProjectionPolicyV1::for_target(
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        );
        assert!(diagnostics.telemetry && diagnostics.log);
        assert!(!diagnostics.input && !diagnostics.storage && !diagnostics.net);
    }

    #[test]
    fn rights_only_shared_and_extra_ram_tokens_are_not_selected() {
        let target_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let caps = [
            Capability {
                res_id: ResId::make(0, 0x100).0,
                rights: (Rights::R | Rights::W | Rights::D).bits(),
                mac: 0x10,
            },
            Capability {
                res_id: ResId::make(0, 0x200).0,
                rights: (Rights::R | Rights::W | Rights::X).bits(),
                mac: 0x20,
            },
            Capability {
                res_id: ResId::make(0, 0x300).0,
                rights: (Rights::R | Rights::W).bits(),
                mac: 0x30,
            },
            test_cap(0x400, 0x40),
        ];
        let grants = [test_grant(target_pid, 3, 1)];
        let mut selected = vec![false; caps.len()];
        mark_target_dma_caps(&grants, target_pid, &mut selected).expect("typed target grant");
        assert_eq!(selected, [false, false, false, true]);
    }

    #[test]
    fn virtio_projection_strips_untyped_irq_resource_hint() {
        let source = [BootVirtioDevice {
            device_id: 0x1041,
            reserved: ResId::make(1, 48).0,
            ..BootVirtioDevice::default()
        }];
        let target = BootInfoLiteTargetV1::network(libos_common::spawn_policy::NETWORKOS_PID);
        let (devices, configs) =
            project_virtio_inventory_for_target(&source, &[], target).expect("typed device");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].reserved, 0);
        assert!(configs.is_empty());
    }

    #[test]
    fn spawn_projection_rejects_cross_service_dma_overlap() {
        let display_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let storage_pid = libos_common::spawn_policy::STORAGEOS_PID;
        let source = BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 0,
                count: 3,
            },
            resp: BootCapRangeV1 {
                offset: 3,
                count: 1,
            },
        };
        let grants = [test_grant(storage_pid, 1, 1)];
        let mut selected = vec![true; 4];
        let caps = [
            test_cap(0x100, 0x10),
            test_cap(0x200, 0x20),
            test_cap(0x300, 0x30),
            test_cap(0x400, 0x40),
        ];
        enforce_target_dma_caps(&caps, &grants, Some(display_pid), &mut selected)
            .expect("foreign DMA range is valid but excluded");
        assert_eq!(selected, [true, false, true, true]);

        let mut map = vec![u32::MAX; selected.len()];
        let mut projected = 0u32;
        for (index, keep) in selected.iter().copied().enumerate() {
            if keep {
                map[index] = projected;
                projected += 1;
            }
        }
        assert_eq!(
            project_spawn_cap_ranges(&map, source),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn spawn_projection_preserves_two_disjoint_exact_ranges() {
        let map = [u32::MAX, 0, 1, u32::MAX, 2, 3];
        let source = BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 1,
                count: 2,
            },
            resp: BootCapRangeV1 {
                offset: 4,
                count: 2,
            },
        };
        assert_eq!(
            project_spawn_cap_ranges(&map, source),
            Ok(BootSpawnRingCapsV1 {
                req: BootCapRangeV1 {
                    offset: 0,
                    count: 2,
                },
                resp: BootCapRangeV1 {
                    offset: 2,
                    count: 2,
                },
            })
        );
    }

    #[test]
    fn spawn_projection_rejects_overlapping_and_partial_ranges() {
        let contiguous_map = [0, 1, 2, 3];
        let overlapping = BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 0,
                count: 2,
            },
            resp: BootCapRangeV1 {
                offset: 1,
                count: 2,
            },
        };
        assert_eq!(
            project_spawn_cap_ranges(&contiguous_map, overlapping),
            Err(BootInfoLiteError::BadLayout)
        );

        let partial_map = [0, 1, u32::MAX, 2];
        let partial = BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 0,
                count: 3,
            },
            resp: BootCapRangeV1 {
                offset: 3,
                count: 1,
            },
        };
        assert_eq!(
            project_spawn_cap_ranges(&partial_map, partial),
            Err(BootInfoLiteError::BadLayout)
        );

        let out_of_bounds = BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 0,
                count: 2,
            },
            resp: BootCapRangeV1 {
                offset: 3,
                count: 2,
            },
        };
        assert_eq!(
            project_spawn_cap_ranges(&contiguous_map, out_of_bounds),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn framebuffer_projection_requires_exact_token_and_owned_typed_grant() {
        let display_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let storage_pid = libos_common::spawn_policy::STORAGEOS_PID;
        let caps = [test_cap(0x100, 0x10), test_cap(0x101, 0x11)];
        let exact = abi::bootinfo::BootFbInfo {
            width: 1024,
            height: 2,
            pitch: 4096,
            bpp: 32,
            fb_range_cap: abi::bootinfo::BootCapability {
                res_id: caps[0].res_id,
                rights: caps[0].rights,
                mac: caps[0].mac,
            },
        };
        assert_eq!(
            select_fb_caps_from_exact_dma_grant(
                &caps,
                &exact,
                &[test_grant(display_pid, 0, 2)],
                display_pid,
            ),
            Ok(Some((0, 2)))
        );
        assert_eq!(
            select_fb_caps_from_exact_dma_grant(
                &caps,
                &exact,
                &[test_grant(storage_pid, 0, 2)],
                display_pid,
            ),
            Err(BootInfoLiteError::BadLayout)
        );

        let exact_cap = exact.fb_range_cap;
        let forged = abi::bootinfo::BootFbInfo {
            fb_range_cap: abi::bootinfo::BootCapability {
                res_id: exact_cap.res_id,
                rights: exact_cap.rights,
                mac: exact_cap.mac ^ 1,
            },
            ..exact
        };
        assert_eq!(
            select_fb_caps_from_exact_dma_grant(
                &caps,
                &forged,
                &[test_grant(display_pid, 0, 2)],
                display_pid,
            ),
            Err(BootInfoLiteError::BadLayout)
        );
    }

    #[test]
    fn non_dma_alias_cannot_reintroduce_a_foreign_dma_bearer_token() {
        let display_pid = libos_common::spawn_policy::DISPLAYOS_PID;
        let storage_pid = libos_common::spawn_policy::STORAGEOS_PID;
        let foreign = test_cap(0x100, 0x10);
        let target = test_cap(0x200, 0x20);
        let caps = [foreign, foreign, target];
        let grants = [test_grant(storage_pid, 0, 1), test_grant(display_pid, 2, 1)];
        let mut selected = vec![true; caps.len()];
        enforce_target_dma_caps(&caps, &grants, Some(display_pid), &mut selected)
            .expect("well-formed grant bounds");
        assert_eq!(selected, [false, false, true]);
    }
}

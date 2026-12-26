use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::aarch64::{map_device_block_2m, phys_to_virt};

pub(crate) use super::pci_controller_core::ControllerError;
pub(crate) use super::pci_controller_core::RetainedCpuBarWindowV1;
use super::pci_controller_core::{
    AssignedFunction, ConfigAccess, ModernCapabilities, assign_controller, assign_endpoint,
    common_config, modern_capabilities, modern_endpoint_capabilities, read_assigned_pci_dword_v1,
};
use super::pci_discovery_core::{DiscoveryError, EcamHost, parse_virt_hardware, scan_headers};

pub(crate) use super::pci_discovery_core::PciHeader;

struct ControllerConfig {
    target: PciHeader,
}

impl ConfigAccess for ControllerConfig {
    fn read32(&mut self, h: PciHeader, offset: u16) -> Result<u32, ControllerError> {
        let address = ecam_addr(h.bus, h.device, h.function, offset, 4)
            .ok_or(ControllerError::ConfigAccess)?;
        Ok(unsafe { ptr::read_volatile(phys_to_virt(address) as *const u32) })
    }
    fn read16(&mut self, h: PciHeader, offset: u16) -> Result<u16, ControllerError> {
        let address = ecam_addr(h.bus, h.device, h.function, offset, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        Ok(unsafe { ptr::read_volatile(phys_to_virt(address) as *const u16) })
    }
    fn write32(&mut self, h: PciHeader, offset: u16, value: u32) -> Result<(), ControllerError> {
        if h != self.target || !(0x10..=0x24).contains(&offset) {
            return Err(ControllerError::ConfigAccess);
        }
        let address = ecam_addr(h.bus, h.device, h.function, offset, 4)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe { ptr::write_volatile(phys_to_virt(address) as *mut u32, value) };
        Ok(())
    }
    fn write16(&mut self, h: PciHeader, offset: u16, value: u16) -> Result<(), ControllerError> {
        if h != self.target || offset != 4 || value & 5 != 0 {
            return Err(ControllerError::ConfigAccess);
        }
        let address = ecam_addr(h.bus, h.device, h.function, offset, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe { ptr::write_volatile(phys_to_virt(address) as *mut u16, value) };
        Ok(())
    }
}

struct IommuController {
    assigned: AssignedFunction,
    features: u64,
    queues: u16,
}

static IOMMU_CONTROLLER: spin::Once<Result<IommuController, ControllerError>> = spin::Once::new();

/// One Kernel-owned controller, derived only from the verified firmware route.
/// No generic claim inventory, user MMIO grant, endpoint binding or DMA is
/// published. Failed or ambiguous setup is sticky for this boot.
pub(crate) fn prepare_iommu_controller() -> Result<(u8, u8, u8, u64, u16), ControllerError> {
    let result = IOMMU_CONTROLLER.call_once(|| {
        let inventory = DISCOVERY
            .get()
            .and_then(|v| v.as_ref().ok())
            .ok_or(ControllerError::InvalidIdentity)?;
        let topology = inventory
            .host
            .iommu
            .ok_or(ControllerError::InvalidIdentity)?;
        let headers = &inventory.headers[..inventory.count];
        let target = topology
            .controller(headers)
            .map_err(|_| ControllerError::InvalidIdentity)?;
        let aperture = inventory
            .host
            .legacy_mmio
            .ok_or(ControllerError::ApertureFull)?;
        let mut config = ControllerConfig { target };
        let (assigned, (features, queues)) = assign_controller(
            &mut config,
            headers,
            target,
            aperture,
            |assigned, config| {
                let (base, _) = common_config(assigned, config)?;
                // The checked low aperture already has the boot Device mapping.
                let common = phys_to_virt(base);
                let (features, queues, status) = unsafe {
                    let selector = common.cast::<u32>();
                    let original = ptr::read_volatile(selector);
                    ptr::write_volatile(selector, 0);
                    core::arch::asm!("dsb osh", options(nostack, preserves_flags));
                    let low = ptr::read_volatile(common.add(4).cast::<u32>());
                    ptr::write_volatile(selector, 1);
                    core::arch::asm!("dsb osh", options(nostack, preserves_flags));
                    let high = ptr::read_volatile(common.add(4).cast::<u32>());
                    ptr::write_volatile(selector, original);
                    core::arch::asm!("dsb osh", options(nostack, preserves_flags));
                    if ptr::read_volatile(selector) != original {
                        return Err(ControllerError::RestoreUnknown);
                    }
                    (
                        u64::from(low) | (u64::from(high) << 32),
                        ptr::read_volatile(common.add(18).cast::<u16>()),
                        ptr::read_volatile(common.add(20)),
                    )
                };
                if features & ((1 << 32) | (1 << 2)) != (1 << 32) | (1 << 2)
                    || queues < 2
                    || status != 0
                {
                    return Err(ControllerError::InvalidTransport);
                }
                Ok((features, queues))
            },
        )?;
        Ok(IommuController {
            assigned,
            features,
            queues,
        })
    });
    match result {
        Ok(c) => Ok((
            c.assigned.header.bus,
            c.assigned.header.device,
            c.assigned.header.function,
            c.features,
            c.queues,
        )),
        Err(error) => Err(*error),
    }
}

static IOMMU_TRANSPORT_TAKEN: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// One exact Kernel controller consumer for this boot. Not Clone/Copy or a
/// generic PCI writer. Its BAR owner remains retained even after transport stop.
pub(crate) struct IommuControllerAccess {
    controller: &'static IommuController,
    capabilities: ModernCapabilities,
}
impl IommuControllerAccess {
    pub(crate) fn header(&self) -> PciHeader {
        self.controller.assigned.header
    }
    pub(crate) fn capabilities(&self) -> ModernCapabilities {
        self.capabilities
    }
    pub(crate) fn endpoint_headers(
        &self,
    ) -> Result<heapless::Vec<(u32, PciHeader), 128>, ControllerError> {
        let inventory = DISCOVERY
            .get()
            .and_then(|v| v.as_ref().ok())
            .ok_or(ControllerError::InvalidIdentity)?;
        let topology = inventory
            .host
            .iommu
            .ok_or(ControllerError::InvalidIdentity)?;
        let mut endpoints = heapless::Vec::new();
        for header in &inventory.headers[..inventory.count] {
            if let Some(endpoint) = topology.endpoint_id(header) {
                endpoints
                    .push((endpoint, *header))
                    .map_err(|_| ControllerError::InvalidIdentity)?;
            }
        }
        Ok(endpoints)
    }
    pub(crate) fn enable_request_queue_dma(
        &mut self,
        memory: &crate::iommu::ControllerQueueMemory,
    ) -> Result<(), ControllerError> {
        if !memory.ready_for_controller(self.header()) {
            return Err(ControllerError::InvalidIdentity);
        }
        let h = self.header();
        let address =
            ecam_addr(h.bus, h.device, h.function, 4, 2).ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            let command = phys_to_virt(address).cast::<u16>();
            let before = ptr::read_volatile(command);
            if before & 7 != 2 {
                return Err(ControllerError::InvalidIdentity);
            }
            ptr::write_volatile(command, before | 4);
            if ptr::read_volatile(command) != before | 4 {
                return Err(ControllerError::ReadbackMismatch);
            }
        }
        Ok(())
    }
    pub(crate) fn disable_request_queue_dma(&mut self) -> Result<(), ControllerError> {
        let h = self.header();
        let address =
            ecam_addr(h.bus, h.device, h.function, 4, 2).ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            let command = phys_to_virt(address).cast::<u16>();
            let stopped = ptr::read_volatile(command) & !4;
            ptr::write_volatile(command, stopped);
            if ptr::read_volatile(command) != stopped {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        Ok(())
    }
}

pub(crate) fn take_iommu_controller_access() -> Result<IommuControllerAccess, ControllerError> {
    prepare_iommu_controller()?;
    let inventory = DISCOVERY
        .get()
        .and_then(|v| v.as_ref().ok())
        .ok_or(ControllerError::InvalidIdentity)?;
    if !inventory
        .host
        .iommu
        .is_some_and(|topology| topology.dma_coherent())
    {
        return Err(ControllerError::InvalidTransport);
    }
    if IOMMU_TRANSPORT_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(ControllerError::InvalidIdentity);
    }
    let controller = IOMMU_CONTROLLER
        .get()
        .and_then(|v| v.as_ref().ok())
        .ok_or(ControllerError::InvalidIdentity)?;
    let mut config = ControllerConfig {
        target: controller.assigned.header,
    };
    let capabilities = modern_capabilities(&controller.assigned, &mut config)?;
    if capabilities.common.is_none()
        || capabilities.notify.is_none()
        || capabilities.device.is_none()
    {
        return Err(ControllerError::InvalidTransport);
    }
    Ok(IommuControllerAccess {
        controller,
        capabilities,
    })
}

struct EndpointCpuResource {
    endpoint: u32,
    resource: u32,
    generation: u64,
    assigned: super::pci_controller_core::RetainedAssignedFunctionV1,
    common: (u64, u64),
    normal_command: Option<super::pci_controller_core::NormalCommandOwnerV2>,
}
struct EndpointCpuRegistry {
    records: alloc::vec::Vec<EndpointCpuResource>,
    quarantined: bool,
    failed_key: Option<(u32, u64)>,
}
static ENDPOINT_CPU_RESOURCES: crate::sync::Mutex<EndpointCpuRegistry> =
    crate::sync::Mutex::new(EndpointCpuRegistry {
        records: alloc::vec::Vec::new(),
        quarantined: false,
        failed_key: None,
    });

/// A page-complete window minted only from this registry's actual assignment.
/// Numeric BAR selectors never construct this owner outside the registry.
pub(crate) struct EndpointBarRangeV1 {
    window: super::pci_controller_core::RetainedCpuBarWindowV1,
    resource: u32,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

impl EndpointBarRangeV1 {
    pub(crate) fn range(&self) -> (u64, u64) {
        self.window.range()
    }
    pub(crate) fn parent(&self) -> (u32, crate::cap::res_table::ResAuthoritySnapshotV1) {
        (self.resource, self.authority)
    }
}

pub(crate) fn retain_endpoint_bar_pages_v1(
    endpoint: u32,
    resource: u32,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    bar: u8,
    offset: u64,
    length: u64,
) -> Result<EndpointBarRangeV1, ControllerError> {
    if offset % 4096 != 0
        || length == 0
        || length % 4096 != 0
        || length > 4096 * crate::memory::endpoint_mmio_core::ENDPOINT_MMIO_MAX_PAGES_V1 as u64
    {
        return Err(ControllerError::InvalidBar);
    }
    let registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| {
            r.endpoint == endpoint
                && r.resource == resource
                && r.generation == authority.incarnation
        })
        .ok_or(ControllerError::InvalidIdentity)?;
    let (physical, length) = record
        .assigned
        .function()
        .bar(bar)
        .and_then(|b| b.subrange(offset, length))
        .filter(|(physical, _)| physical % 4096 == 0)
        .ok_or(ControllerError::InvalidBar)?;
    Ok(EndpointBarRangeV1 {
        window: record.assigned.retain_cpu_window(physical, length)?,
        resource,
        authority,
    })
}

/// Called only from exact typed endpoint publication under CAP/runtime custody.
/// Device selection remains the caller's endpoint index; no service PID policy.
pub(crate) fn open_endpoint_cpu(
    endpoint: u32,
    resource: u32,
    generation: u64,
) -> Result<(), ControllerError> {
    let inventory = DISCOVERY
        .get()
        .and_then(|v| v.as_ref().ok())
        .ok_or(ControllerError::InvalidIdentity)?;
    let topology = inventory
        .host
        .iommu
        .ok_or(ControllerError::InvalidIdentity)?;
    let headers = &inventory.headers[..inventory.count];
    let target = headers
        .iter()
        .find(|h| topology.endpoint_id(h) == Some(endpoint))
        .copied()
        .ok_or(ControllerError::InvalidIdentity)?;
    let controller = IOMMU_CONTROLLER
        .get()
        .and_then(|v| v.as_ref().ok())
        .ok_or(ControllerError::InvalidIdentity)?;
    let aperture = inventory
        .host
        .legacy_mmio
        .ok_or(ControllerError::ApertureFull)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined
        || generation == 0
        || resource >> 28 != u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
        || registry.records.len() == 128
        || registry
            .records
            .iter()
            .any(|r| r.endpoint == endpoint || r.resource == resource)
    {
        return Err(ControllerError::InvalidIdentity);
    }
    registry
        .records
        .try_reserve_exact(1)
        .map_err(|_| ControllerError::ApertureFull)?;
    let retained = super::pci_controller_core::PreparedAssignedFunctionRetentionV1::new();
    let mut occupied: heapless::Vec<&AssignedFunction, 129> = heapless::Vec::new();
    occupied
        .push(&controller.assigned)
        .map_err(|_| ControllerError::InvalidIdentity)?;
    for r in &registry.records {
        occupied
            .push(r.assigned.function())
            .map_err(|_| ControllerError::InvalidIdentity)?;
    }
    let mut config = ControllerConfig { target };
    let result = assign_endpoint(
        &mut config,
        headers,
        target,
        aperture,
        &occupied,
        |assigned, config| {
            let caps = modern_endpoint_capabilities(assigned, config)?;
            if caps.common.is_none() || caps.notify.is_none() || caps.device.is_none() {
                return Err(ControllerError::InvalidTransport);
            }
            Ok(caps.common.unwrap())
        },
    );
    drop(occupied);
    match result {
        Ok((assigned, (base, length))) => {
            let mut assigned = retained.complete(assigned);
            // The actual common-register read retains the same assignment
            // that close must restore; no naked range survives this owner.
            if let Err(error) = assigned.validate_cpu_window(&mut config, base, length, |window| {
                let (base, length) = window.range();
                if length > 20 && unsafe { ptr::read_volatile(phys_to_virt(base).add(20)) } == 0 {
                    Ok(())
                } else {
                    Err(ControllerError::InvalidTransport)
                }
            }) {
                if error == ControllerError::RestoreUnknown {
                    registry.quarantined = true;
                    registry.failed_key = Some((resource, generation));
                }
                return Err(error);
            }
            crate::serial_println!(
                "[PCI endpoint diagnostic] endpoint={} BAR4={:?} CPU decode only BME=false acceptance_eligible=false",
                endpoint,
                assigned.function().bar(4)
            );
            registry.records.push(EndpointCpuResource {
                endpoint,
                resource,
                generation,
                assigned,
                common: (base, length),
                normal_command: None,
            });
            Ok(())
        }
        Err(error) => {
            if error == ControllerError::RestoreUnknown {
                registry.quarantined = true;
                registry.failed_key = Some((resource, generation));
            }
            Err(error)
        }
    }
}

/// Borrow actual common registers only through the resource layer's real
/// Active fence owner. This window is not BME or a device-reset terminal.
pub(crate) fn retain_probe_endpoint_common_v1(
    authority: &crate::iommu::authority::FencedProbeBorrowV1<'_>,
) -> Result<super::pci_controller_core::RetainedCpuBarWindowV1, ControllerError> {
    let (endpoint, resource, generation) = authority
        .cpu_owner_parts()
        .ok_or(ControllerError::InvalidIdentity)?;
    let registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|record| {
            record.endpoint == endpoint
                && record.resource == resource
                && record.generation == generation
        })
        .ok_or(ControllerError::InvalidIdentity)?;
    let mut config = ControllerConfig {
        target: record.assigned.function().header,
    };
    super::pci_controller_core::validate_assigned(&mut config, record.assigned.function(), false)?;
    record
        .assigned
        .retain_cpu_window(record.common.0, record.common.1)
}

/// Issued only after this exact owned window observed status=0 and the exact
/// retained assignment observed BME off. This does not prove UNMAP or DMA.
pub(crate) struct KnownStoppedProbeV1 {
    common: RetainedCpuBarWindowV1,
    endpoint: u32,
    resource: u32,
    generation: u64,
}

/// Diagnostic arm observation only; ordinary DMA authority stays Disabled.
/// Private fields can only be issued by actual register read/BME readback.
pub(crate) struct DiagnosticProbeArmV1 {
    endpoint: u32,
    resource: u32,
    generation: u64,
    offered: u64,
    driver: u64,
    status: u8,
}

/// Actual retained assignment readback. This value cannot arm BME or authorize DMA.
pub(crate) struct KnownUnarmedActivationDeviceV2 {
    key: (u32, u32, u64),
}
impl KnownUnarmedActivationDeviceV2 {
    pub(crate) fn matches_key(&self, key: (u32, u32, u64)) -> bool {
        self.key == key
    }
}
pub(crate) fn observe_unarmed_activation_device_v2(
    scope: &crate::iommu::authority::DeviceFenceBorrowV2<'_>,
) -> Result<KnownUnarmedActivationDeviceV2, ControllerError> {
    observe_unarmed_assigned_device(|| scope.cpu_owner_parts())
}
pub(crate) fn observe_normal_dma_device_off_v1(
    scope: &crate::iommu::authority::NormalDeviceStopBorrowV1<'_>,
) -> Result<(), ControllerError> {
    observe_unarmed_assigned_device(|| scope.cpu_owner_parts()).map(|_| ())
}
fn observe_unarmed_assigned_device(
    mut current: impl FnMut() -> Option<(u32, u32, u64)>,
) -> Result<KnownUnarmedActivationDeviceV2, ControllerError> {
    let key = current().ok_or(ControllerError::InvalidIdentity)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let mut config = ControllerConfig {
        target: record.assigned.function().header,
    };
    // false requires actual BME off as well as every retained BAR/config bit.
    if super::pci_controller_core::validate_assigned(&mut config, record.assigned.function(), false)
        .is_err()
        || record.common.1 < 56
        || unsafe { ptr::read_volatile(phys_to_virt(record.common.0).add(20)) } != 0
        || current() != Some(key)
    {
        registry.quarantined = true;
        return Err(ControllerError::RestoreUnknown);
    }
    Ok(KnownUnarmedActivationDeviceV2 { key })
}
impl DiagnosticProbeArmV1 {
    pub(crate) fn matches(
        &self,
        authority: &crate::iommu::authority::ProbeArmBorrowV1<'_>,
    ) -> bool {
        authority.cpu_owner_parts() == Some((self.endpoint, self.resource, self.generation))
            && super::pci_controller_core::validate_probe_platform_features_v1(
                self.offered,
                self.driver,
                self.status,
            )
            .is_ok()
    }
}

/// Actual normal-candidate BME readback, separate from every diagnostic receipt.
/// It is not an IOMMU activation receipt or ordinary DMA authority.
pub(crate) struct ActivationDeviceArmV2 {
    key: (u32, u32, u64),
    offered: u64,
    driver: u64,
    status: u8,
}
impl ActivationDeviceArmV2 {
    pub(crate) fn matches(
        &self,
        authority: &crate::iommu::authority::ActivationArmBorrowV2<'_>,
    ) -> bool {
        authority.cpu_owner_parts() == Some(self.key)
            && super::pci_controller_core::validate_probe_platform_features_v1(
                self.offered,
                self.driver,
                self.status,
            )
            .is_ok()
    }
    pub(crate) fn matches_key(&self, key: (u32, u32, u64)) -> bool {
        self.key == key
    }
}
pub(crate) struct KnownStoppedActivationDeviceV2 {
    key: (u32, u32, u64),
}
impl KnownStoppedActivationDeviceV2 {
    pub(crate) fn matches_key(&self, key: (u32, u32, u64)) -> bool {
        self.key == key
    }
}

pub(crate) fn arm_activation_device_v2(
    authority: &crate::iommu::authority::ActivationArmBorrowV2<'_>,
) -> Result<ActivationDeviceArmV2, ControllerError> {
    arm_assigned_dma_device(|| authority.cpu_owner_parts())
}
pub(crate) fn arm_normal_dma_device_v1(
    authority: &crate::iommu::authority::NormalDeviceStartBorrowV1<'_>,
) -> Result<(), ControllerError> {
    let key = authority
        .cpu_owner_parts()
        .ok_or(ControllerError::InvalidIdentity)?;
    let irq = authority.irq().ok_or(ControllerError::InvalidIdentity)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let index = registry
        .records
        .iter()
        .position(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let record = &mut registry.records[index];
    if record.normal_command.is_some() {
        return Err(ControllerError::UnsupportedPeerState);
    }
    let result = (|| {
        let assigned = record.assigned.function();
        let header = assigned.header;
        let mut config = ControllerConfig { target: header };
        super::pci_controller_core::validate_assigned(&mut config, assigned, false)?;
        let base = phys_to_virt(record.common.0);
        if record.common.1 < 56 {
            return Err(ControllerError::InvalidTransport);
        }
        if authority.cpu_owner_parts() != Some(key) {
            return Err(ControllerError::InvalidIdentity);
        }
        let owner = super::pci_controller_core::NormalCommandOwnerV2::prepare(assigned);
        let commands = owner.commands();
        record.normal_command = Some(owner);
        let _irq_borrow = irq.borrow().ok_or(ControllerError::InvalidIdentity)?;
        let (status, generation) = inspect_normal_platform(base)?;
        let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            let command = phys_to_virt(address).cast::<u16>();
            if ptr::read_volatile(command) != commands.baseline() {
                return Err(ControllerError::RestoreUnknown);
            }
            ptr::write_volatile(command, commands.enabled());
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(command) != commands.enabled() {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        super::pci_controller_core::validate_normal_intx_enabled(
            &mut config,
            record.assigned.function(),
            &commands,
        )
        .map_err(|_| ControllerError::RestoreUnknown)?;
        if unsafe { ptr::read_volatile(base.add(20)) } != status
            || unsafe { ptr::read_volatile(base.add(21)) } != generation
            || authority.cpu_owner_parts() != Some(key)
        {
            return Err(ControllerError::RestoreUnknown);
        }
        Ok(())
    })();
    if let Some(owner) = record.normal_command.as_mut() {
        owner.finish_enable(result.is_ok());
        if result.is_err() {
            registry.quarantined = true;
            registry.failed_key = Some((key.1, key.2));
        }
    }
    result
}
fn inspect_normal_platform(base: *mut u8) -> Result<(u8, u8), ControllerError> {
    let status = unsafe { ptr::read_volatile(base.add(20)) };
    let generation = unsafe { ptr::read_volatile(base.add(21)) };
    let mut features = [0u64; 2];
    for (index, (selector_offset, value_offset)) in [(0, 4), (8, 12)].into_iter().enumerate() {
        unsafe {
            let selector = base.add(selector_offset).cast::<u32>();
            let original = ptr::read_volatile(selector);
            ptr::write_volatile(selector, 0);
            core::arch::asm!("dsb osh", options(nostack));
            let low = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
            ptr::write_volatile(selector, 1);
            core::arch::asm!("dsb osh", options(nostack));
            let high = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
            ptr::write_volatile(selector, original);
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(selector) != original {
                return Err(ControllerError::RestoreUnknown);
            }
            features[index] = low | high << 32;
        }
    }
    super::pci_controller_core::validate_probe_platform_features_v1(
        features[0],
        features[1],
        status,
    )?;
    Ok((status, generation))
}
pub(crate) fn prepare_normal_dma_irq_v2(
    authority: &crate::iommu::authority::NormalDeviceStartBorrowV1<'_>,
    irq: crate::cap::Capability,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<super::irq::DmaIrqDependencyV2, ControllerError> {
    let key = authority
        .cpu_owner_parts()
        .ok_or(ControllerError::InvalidIdentity)?;
    let (pid, root) = authority.target().ok_or(ControllerError::InvalidIdentity)?;
    let registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let header = record.assigned.function().header;
    let mut config = ControllerConfig { target: header };
    super::pci_controller_core::validate_assigned(&mut config, record.assigned.function(), false)?;
    let inventory = DISCOVERY
        .get()
        .and_then(|v| v.as_ref().ok())
        .ok_or(ControllerError::InvalidIdentity)?;
    let route = inventory
        .host
        .interrupts
        .and_then(|t| t.route(header))
        .ok_or(ControllerError::InvalidTransport)?;
    if route.trigger != 4 || irq.res_id != (0x10000000 | route.intid) {
        return Err(ControllerError::InvalidIdentity);
    }
    super::irq::retain_dma_irq_dependency_v2(pid, root, irq, caps)
        .ok_or(ControllerError::InvalidIdentity)
}
fn arm_assigned_dma_device(
    mut current: impl FnMut() -> Option<(u32, u32, u64)>,
) -> Result<ActivationDeviceArmV2, ControllerError> {
    let key = current().ok_or(ControllerError::InvalidIdentity)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let result = (|| {
        if record.common.1 < 56 {
            return Err(ControllerError::InvalidTransport);
        }
        let header = record.assigned.function().header;
        let mut config = ControllerConfig { target: header };
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            false,
        )?;
        let base = phys_to_virt(record.common.0);
        let status = unsafe { ptr::read_volatile(base.add(20)) };
        let config_generation = unsafe { ptr::read_volatile(base.add(21)) };
        let mut features = [0u64; 2];
        // Read negotiated values, restoring both selectors exactly. Device
        // negotiation and queue configuration belong to libOS, not Kernel.
        for (index, (selector_offset, value_offset)) in [(0, 4), (8, 12)].into_iter().enumerate() {
            unsafe {
                let selector = base.add(selector_offset).cast::<u32>();
                let original = ptr::read_volatile(selector);
                ptr::write_volatile(selector, 0);
                core::arch::asm!("dsb osh", options(nostack));
                let low = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
                ptr::write_volatile(selector, 1);
                core::arch::asm!("dsb osh", options(nostack));
                let high = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
                ptr::write_volatile(selector, original);
                core::arch::asm!("dsb osh", options(nostack));
                if ptr::read_volatile(selector) != original {
                    return Err(ControllerError::RestoreUnknown);
                }
                features[index] = low | high << 32;
            }
        }
        super::pci_controller_core::validate_probe_platform_features_v1(
            features[0],
            features[1],
            status,
        )?;
        if unsafe { ptr::read_volatile(base.add(20)) } != status
            || unsafe { ptr::read_volatile(base.add(21)) } != config_generation
            || current() != Some(key)
        {
            return Err(ControllerError::InvalidTransport);
        }
        let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            let command = phys_to_virt(address).cast::<u16>();
            let before = ptr::read_volatile(command);
            if before & 7 != 2 {
                return Err(ControllerError::UnsupportedPeerState);
            }
            ptr::write_volatile(command, before | 4); // one BME effect
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(command) != before | 4 {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            true,
        )
        .map_err(|_| ControllerError::RestoreUnknown)?;
        if unsafe { ptr::read_volatile(base.add(20)) } != status
            || unsafe { ptr::read_volatile(base.add(21)) } != config_generation
            || current() != Some(key)
        {
            return Err(ControllerError::RestoreUnknown);
        }
        Ok(ActivationDeviceArmV2 {
            key,
            offered: features[0],
            driver: features[1],
            status,
        })
    })();
    if matches!(result, Err(ControllerError::RestoreUnknown)) {
        registry.quarantined = true;
        registry.failed_key = Some((key.1, key.2));
    }
    result
}

pub(crate) fn stop_activation_device_v2(
    authority: &crate::iommu::authority::ActivationStopBorrowV2<'_>,
) -> Result<KnownStoppedActivationDeviceV2, ControllerError> {
    stop_assigned_dma_device(|| authority.cpu_owner_parts())
}
pub(crate) fn stop_normal_dma_device_v1(
    authority: &crate::iommu::authority::NormalDeviceStopBorrowV1<'_>,
) -> Result<(), ControllerError> {
    let key = authority
        .cpu_owner_parts()
        .ok_or(ControllerError::InvalidIdentity)?;
    if !authority.retains_irq_dependency() {
        return Err(ControllerError::InvalidIdentity);
    }
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    // A sibling failure does not cancel this actual retained DMA+IRQ owner's
    // safety stop. This path never clears quarantine or enables another device.
    let index = registry
        .records
        .iter()
        .position(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let record = &mut registry.records[index];
    let owner = record
        .normal_command
        .as_mut()
        .ok_or(ControllerError::InvalidIdentity)?;
    let commands = owner.begin_stop()?;
    let result = (|| {
        let header = record.assigned.function().header;
        let mut config = ControllerConfig { target: header };
        super::pci_controller_core::observe_normal_intx_stop_source(
            &mut config,
            record.assigned.function(),
            &commands,
        )?;
        let status = unsafe { phys_to_virt(record.common.0).add(20) };
        if record.common.1 < 56
            || unsafe { ptr::read_volatile(status) } != 0
            || authority.cpu_owner_parts() != Some(key)
        {
            return Err(ControllerError::InvalidTransport);
        }
        let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            let command = phys_to_virt(address).cast::<u16>();
            ptr::write_volatile(command, commands.baseline());
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(command) != commands.baseline() || ptr::read_volatile(status) != 0
            {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            false,
        )
        .map_err(|_| ControllerError::RestoreUnknown)?;
        if authority.cpu_owner_parts() != Some(key) {
            return Err(ControllerError::RestoreUnknown);
        }
        Ok(())
    })();
    record
        .normal_command
        .as_mut()
        .unwrap()
        .finish_stop(result.is_ok());
    if result.is_err() {
        registry.quarantined = true;
        registry.failed_key = Some((key.1, key.2));
    }
    result
}
fn stop_assigned_dma_device(
    mut current: impl FnMut() -> Option<(u32, u32, u64)>,
) -> Result<KnownStoppedActivationDeviceV2, ControllerError> {
    let key = current().ok_or(ControllerError::InvalidIdentity)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    // Exact retained failed-arm owner may revoke only its own BME. This does
    // not clear quarantine, restore health, admit another endpoint or rearm.
    if registry.quarantined && registry.failed_key != Some((key.1, key.2)) {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| (r.endpoint, r.resource, r.generation) == key)
        .ok_or(ControllerError::InvalidIdentity)?;
    let result = (|| {
        if record.common.1 < 56 {
            return Err(ControllerError::InvalidTransport);
        }
        let header = record.assigned.function().header;
        let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        let command = phys_to_virt(address).cast::<u16>();
        let before = unsafe { ptr::read_volatile(command) };
        let mut config = ControllerConfig { target: header };
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            before & 4 != 0,
        )?;
        let status = unsafe { phys_to_virt(record.common.0).add(20) };
        // libOS must already have completed its device queue/status reset.
        if unsafe { ptr::read_volatile(status) } != 0 || current() != Some(key) {
            return Err(ControllerError::InvalidTransport);
        }
        unsafe {
            ptr::write_volatile(command, before & !4);
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(command) != before & !4 || ptr::read_volatile(status) != 0 {
                return Err(ControllerError::RestoreUnknown);
            }
        }
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            false,
        )
        .map_err(|_| ControllerError::RestoreUnknown)?;
        if current() != Some(key) {
            return Err(ControllerError::RestoreUnknown);
        }
        Ok(KnownStoppedActivationDeviceV2 { key })
    })();
    if matches!(result, Err(ControllerError::RestoreUnknown)) {
        registry.quarantined = true;
        registry.failed_key = Some((key.1, key.2));
    }
    result
}

pub(crate) fn arm_probe_endpoint_v1(
    authority: &crate::iommu::authority::ProbeArmBorrowV1<'_>,
    common: &RetainedCpuBarWindowV1,
) -> Result<DiagnosticProbeArmV1, ControllerError> {
    let (endpoint, resource, generation) = authority
        .cpu_owner_parts()
        .ok_or(ControllerError::InvalidIdentity)?;
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|r| r.endpoint == endpoint && r.resource == resource && r.generation == generation)
        .ok_or(ControllerError::InvalidIdentity)?;
    if !common.belongs_to(&record.assigned)
        || common.range() != record.common
        || common.range().1 < 56
    {
        return Err(ControllerError::InvalidIdentity);
    }
    let header = record.assigned.function().header;
    let mut config = ControllerConfig { target: header };
    super::pci_controller_core::validate_assigned(&mut config, record.assigned.function(), false)?;
    let base = phys_to_virt(common.range().0);
    let status = unsafe { ptr::read_volatile(base.add(20)) };
    let generation_before = unsafe { ptr::read_volatile(base.add(21)) };
    // Only the read selectors change, under the actual N=2 writer borrow.
    // Negotiation/queue configuration remain in libOS.
    let mut features = [0u64; 2];
    for (index, (selector_offset, value_offset)) in [(0, 4), (8, 12)].into_iter().enumerate() {
        unsafe {
            let selector = base.add(selector_offset).cast::<u32>();
            let original = ptr::read_volatile(selector);
            ptr::write_volatile(selector, 0);
            core::arch::asm!("dsb osh", options(nostack));
            let low = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
            ptr::write_volatile(selector, 1);
            core::arch::asm!("dsb osh", options(nostack));
            let high = u64::from(ptr::read_volatile(base.add(value_offset).cast::<u32>()));
            ptr::write_volatile(selector, original);
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(selector) != original {
                registry.quarantined = true;
                return Err(ControllerError::RestoreUnknown);
            }
            features[index] = low | high << 32;
        }
    }
    super::pci_controller_core::validate_probe_platform_features_v1(
        features[0],
        features[1],
        status,
    )?;
    if unsafe { ptr::read_volatile(base.add(20)) } != status
        || unsafe { ptr::read_volatile(base.add(21)) } != generation_before
        || authority.cpu_owner_parts() != Some((endpoint, resource, generation))
    {
        return Err(ControllerError::InvalidTransport);
    }
    let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
        .ok_or(ControllerError::ConfigAccess)?;
    unsafe {
        let command = phys_to_virt(address).cast::<u16>();
        let before = ptr::read_volatile(command);
        if before & 7 != 2 {
            return Err(ControllerError::UnsupportedPeerState);
        }
        // One effect, under exact resource/fence/window/actual writer custody.
        ptr::write_volatile(command, before | 4);
        core::arch::asm!("dsb osh", options(nostack));
        if ptr::read_volatile(command) != before | 4 {
            registry.quarantined = true;
            return Err(ControllerError::RestoreUnknown);
        }
    }
    super::pci_controller_core::validate_assigned(&mut config, record.assigned.function(), true)?;
    if unsafe { ptr::read_volatile(base.add(20)) } != status
        || unsafe { ptr::read_volatile(base.add(21)) } != generation_before
    {
        registry.quarantined = true;
        return Err(ControllerError::RestoreUnknown);
    }
    Ok(DiagnosticProbeArmV1 {
        endpoint,
        resource,
        generation,
        offered: features[0],
        driver: features[1],
        status,
    })
}
impl KnownStoppedProbeV1 {
    pub(crate) fn matches(
        &self,
        authority: &crate::iommu::authority::ClosingProbeBorrowV1<'_>,
    ) -> bool {
        authority.cpu_owner_parts() == Some((self.endpoint, self.resource, self.generation))
    }
    pub(crate) fn into_window(self) -> RetainedCpuBarWindowV1 {
        self.common
    }
}

pub(crate) fn stop_probe_endpoint_v1(
    authority: &crate::iommu::authority::ClosingProbeBorrowV1<'_>,
    common: RetainedCpuBarWindowV1,
) -> Result<KnownStoppedProbeV1, (ControllerError, RetainedCpuBarWindowV1)> {
    let stopped = (|| {
        let (endpoint, resource, generation) = authority
            .cpu_owner_parts()
            .ok_or(ControllerError::InvalidIdentity)?;
        let mut registry = ENDPOINT_CPU_RESOURCES.lock();
        if registry.quarantined {
            return Err(ControllerError::RestoreUnknown);
        }
        let record = registry
            .records
            .iter()
            .find(|record| {
                record.endpoint == endpoint
                    && record.resource == resource
                    && record.generation == generation
            })
            .ok_or(ControllerError::InvalidIdentity)?;
        if !common.belongs_to(&record.assigned)
            || common.range() != record.common
            || common.range().1 < 56
        {
            return Err(ControllerError::InvalidIdentity);
        }
        let header = record.assigned.function().header;
        let mut config = ControllerConfig { target: header };
        // A diagnostic arm may have set only BME. All other bits, header,
        // BARs and ROM must still match the actual retained assignment.
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            true,
        )?;
        let status = unsafe { phys_to_virt(common.range().0).add(20) };
        let frequency = crate::arch::aarch64::timer::read_cntfrq();
        let ticks = frequency
            .checked_add(9)
            .map(|n| n / 10)
            .filter(|n| *n != 0)
            .ok_or(ControllerError::InvalidTransport)?;
        let deadline = crate::arch::aarch64::timer::read_cntpct()
            .checked_add(ticks)
            .ok_or(ControllerError::InvalidTransport)?;
        // Fixed common transport resource reset, once; no GPU opcode,
        // feature negotiation, queue setup, retry or fallback in Kernel.
        unsafe {
            ptr::write_volatile(status, 0);
            core::arch::asm!("dsb osh", options(nostack));
        }
        let mut reset_known = false;
        for _ in 0..1_000_000 {
            if unsafe { ptr::read_volatile(status) } == 0 {
                reset_known = true;
                break;
            }
            if crate::arch::aarch64::timer::read_cntpct() >= deadline {
                break;
            }
            core::hint::spin_loop();
        }
        if !reset_known {
            registry.quarantined = true;
            return Err(ControllerError::RestoreUnknown);
        }
        let address = ecam_addr(header.bus, header.device, header.function, 4, 2)
            .ok_or(ControllerError::ConfigAccess)?;
        unsafe {
            core::arch::asm!("dsb osh", options(nostack));
            let command = phys_to_virt(address).cast::<u16>();
            let off = ptr::read_volatile(command) & !4;
            ptr::write_volatile(command, off);
            core::arch::asm!("dsb osh", options(nostack));
            if ptr::read_volatile(command) != off || ptr::read_volatile(status) != 0 {
                registry.quarantined = true;
                return Err(ControllerError::RestoreUnknown);
            }
        }
        super::pci_controller_core::validate_assigned(
            &mut config,
            record.assigned.function(),
            false,
        )?;
        Ok((endpoint, resource, generation))
    })(); // PCI custody ends before the caller can re-acquire Runtime.
    match stopped {
        Ok((endpoint, resource, generation)) => Ok(KnownStoppedProbeV1 {
            common,
            endpoint,
            resource,
            generation,
        }),
        Err(error) => Err((error, common)),
    }
}

pub(crate) fn read_endpoint_pci_config_v2(
    endpoint: u32,
    resource: u32,
    generation: u64,
    offset: u16,
) -> Result<u32, ControllerError> {
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let record = registry
        .records
        .iter()
        .find(|record| {
            record.endpoint == endpoint
                && record.resource == resource
                && record.generation == generation
        })
        .ok_or(ControllerError::InvalidIdentity)?;
    let assigned = record.assigned.function();
    let mut config = ControllerConfig {
        target: assigned.header,
    };
    let result = read_assigned_pci_dword_v1(assigned, &mut config, offset);
    if result == Err(ControllerError::RestoreUnknown) {
        registry.quarantined = true;
        registry.failed_key = Some((resource, generation));
    }
    result
}

pub(crate) fn close_endpoint_cpu(
    endpoint: u32,
    resource: u32,
    generation: u64,
) -> Result<(), ControllerError> {
    let mut registry = ENDPOINT_CPU_RESOURCES.lock();
    if registry.quarantined {
        return Err(ControllerError::RestoreUnknown);
    }
    let index = registry
        .records
        .iter()
        .position(|r| {
            r.endpoint == endpoint && r.resource == resource && r.generation == generation
        })
        .ok_or(ControllerError::InvalidIdentity)?;
    let mut config = ControllerConfig {
        target: registry.records[index].assigned.function().header,
    };
    match registry.records[index].assigned.restore(&mut config) {
        Ok(()) => {
            drop(registry.records.swap_remove(index));
            Ok(())
        }
        Err(ControllerError::ConsumerBusy) => Err(ControllerError::ConsumerBusy),
        Err(_) => {
            registry.quarantined = true;
            registry.failed_key = Some((resource, generation));
            Err(ControllerError::RestoreUnknown)
        }
    }
}

#[derive(Debug)]
struct PciDiscovery {
    host: EcamHost,
    extra_ram: Option<super::virt_ram::ExtraRamRange>,
    headers: [PciHeader; 128],
    count: usize,
    firmware_digest: abi::proof::Digest256,
}

static DISCOVERY: spin::Once<Result<PciDiscovery, DiscoveryError>> = spin::Once::new();
static FIRMWARE_DIGEST: spin::Once<abi::proof::Digest256> = spin::Once::new();

/// Call once on the boot CPU after the validated boot DTB and early MMIO
/// mappings are available. Discovery publishes metadata only, never caps.
///
/// # Safety
/// The DTB must be the boot firmware's hardware description, and the early
/// Device mappings must be active. Untrusted guest bytes cannot call this.
pub(crate) unsafe fn discover(
    dtb: &[u8],
) -> Result<(usize, Option<super::virt_ram::ExtraRamRange>), DiscoveryError> {
    let result = DISCOVERY.call_once(|| {
        FIRMWARE_DIGEST.call_once(|| {
            use sha2::{Digest, Sha256};
            abi::proof::Digest256::from_bytes(Sha256::digest(dtb).into())
        });
        let (host, extra_ram) = parse_virt_hardware(dtb)?;
        if !host.is_early_mapped() {
            return Err(DiscoveryError::InvalidEcam);
        }
        let mut headers = [PciHeader::default(); 128];
        let count = scan_headers(host, &mut headers, |address| {
            Ok(unsafe { ptr::read_volatile(phys_to_virt(address) as *const u32) })
        })?;
        if let Some(iommu) = host.iommu {
            iommu.validate_inventory(&headers[..count])?;
        }
        Ok(PciDiscovery {
            host,
            extra_ram,
            headers,
            count,
            firmware_digest: {
                use sha2::{Digest, Sha256};
                abi::proof::Digest256::from_bytes(Sha256::digest(dtb).into())
            },
        })
    });
    match result {
        Ok(inventory) => {
            for header in &inventory.headers[..inventory.count] {
                crate::serial_println!(
                    "[PCI diagnostic] {:?} iommu_endpoint={:?}",
                    header,
                    inventory
                        .host
                        .iommu
                        .and_then(|iommu| iommu.endpoint_id(header))
                );
            }
            Ok((inventory.count, inventory.extra_ram))
        }
        Err(error) => Err(*error),
    }
}

pub(crate) fn firmware_irq_status(
    owner: u32,
    routed: usize,
    error: Option<DiscoveryError>,
) -> abi::pci_irq::DiscoveryStatus {
    use abi::pci_irq::{
        DISCOVERY_ABSENT, DISCOVERY_CAPACITY, DISCOVERY_INVALID, DISCOVERY_READY,
        DISCOVERY_UNSUPPORTED, DiscoveryStatus, VERSION,
    };
    let code = match error {
        None => DISCOVERY_READY,
        Some(DiscoveryError::MissingHost) => DISCOVERY_ABSENT,
        Some(DiscoveryError::UnsupportedTopology) => DISCOVERY_UNSUPPORTED,
        Some(DiscoveryError::InventoryFull) => DISCOVERY_CAPACITY,
        Some(_) => DISCOVERY_INVALID,
    };
    let discovered = DISCOVERY
        .get()
        .and_then(|v| v.as_ref().ok())
        .map_or(0, |v| v.count as u32);
    DiscoveryStatus {
        version: VERSION,
        size: 56,
        code,
        source_owner: owner,
        target_pid: owner,
        discovered,
        routed: routed as u32,
        firmware_digest: FIRMWARE_DIGEST
            .get()
            .copied()
            .unwrap_or(abi::proof::Digest256::zero()),
    }
}
pub(crate) fn firmware_irq_trigger(intid: u32) -> Option<u32> {
    let inventory = DISCOVERY.get()?.as_ref().ok()?;
    let routes = inventory.host.interrupts?;
    let iommu = inventory.host.iommu?;
    inventory.headers[..inventory.count]
        .iter()
        .filter(|h| iommu.endpoint_id(h).is_some())
        .find_map(|h| {
            routes
                .route(*h)
                .filter(|r| r.intid == intid)
                .map(|r| r.trigger)
        })
}

/// Actual firmware/header topology only. Entry tokens remain empty until the
/// boot publisher claims the corresponding real IRQ resources and MACs them.
pub(crate) fn firmware_irq_entries() -> Result<
    (
        abi::proof::Digest256,
        heapless::Vec<abi::pci_irq::Entry, 128>,
    ),
    DiscoveryError,
> {
    let inventory = match DISCOVERY.get() {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Err(*e),
        None => return Err(DiscoveryError::MissingHost),
    };
    let mut entries = heapless::Vec::new();
    if let (Some(iommu), Some(routes)) = (inventory.host.iommu, inventory.host.interrupts) {
        for h in &inventory.headers[..inventory.count] {
            let (Some(endpoint), Some(route)) = (iommu.endpoint_id(h), routes.route(*h)) else {
                continue;
            };
            if route.intid >= 256 || matches!(route.intid, 48 | 49) {
                return Err(DiscoveryError::UnsupportedTopology);
            }
            let actual = ecam_addr(h.bus, h.device, h.function, 0x3c, 4)
                .ok_or(DiscoveryError::InvalidAccess)?;
            let pin =
                (unsafe { ptr::read_volatile(phys_to_virt(actual).cast::<u32>()) } >> 8) as u8;
            if pin != h.interrupt_pin {
                return Err(DiscoveryError::InvalidInterruptTopology);
            }
            entries
                .push(abi::pci_irq::Entry {
                    endpoint,
                    intid: route.intid,
                    trigger: route.trigger,
                    controller: route.controller,
                    bus: h.bus,
                    device: h.device,
                    function: h.function,
                    pin,
                    vendor_id: h.vendor_id,
                    device_id: h.device_id,
                    capability: abi::capability::CapToken::default(),
                })
                .map_err(|_| DiscoveryError::InventoryFull)?;
        }
    }
    Ok((inventory.firmware_digest, entries))
}

/// Move-only actual firmware/RES endowment. Fresh claims precede signing and
/// remain held across BootInfo sealing; CAP publication still needs the pair.
pub(crate) struct PreparedInitialFirmwareIrqEndowmentV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    capabilities: heapless::Vec<abi::capability::CapToken, 128>,
    entries: heapless::Vec<abi::pci_irq::Entry, 128>,
    status: abi::pci_irq::DiscoveryStatus,
    claims: alloc::vec::Vec<Option<crate::cap::table::InitialFirmwareIrqClaimV1>>,
    publication_started: bool,
}
impl PreparedInitialFirmwareIrqEndowmentV1 {
    pub(crate) fn prepare(
        heads: &crate::proc::AarchInitialGenerationPairProcessHeadsV1,
    ) -> Option<Self> {
        let identity = heads.boot_member_for_resource_endowment_exact()?;
        let owner_full_pid = identity.full_pid();
        let (mut entries, error) = match firmware_irq_entries() {
            Ok((_, entries)) => (entries, None),
            Err(error) => (heapless::Vec::new(), Some(error)),
        };
        let status = firmware_irq_status(owner_full_pid, entries.len(), error);
        if !status.valid() {
            return None;
        }
        let mut capabilities: heapless::Vec<abi::capability::CapToken, 128> = heapless::Vec::new();
        let mut claims = alloc::vec::Vec::new();
        claims.try_reserve_exact(entries.len()).ok()?; // storage before first RES effect
        for entry in entries.iter_mut() {
            let resource = crate::cap::resid::ResId::try_make(1, entry.intid)?;
            let capability = match capabilities.iter().find(|cap| cap.res_id == resource.0) {
                Some(cap) => *cap,
                None => {
                    let held = crate::cap::table::InitialFirmwareIrqClaimV1::prepare(
                        owner_full_pid,
                        entry.intid,
                    )?;
                    let cap = held.capability();
                    claims.push(Some(held));
                    capabilities.push(cap).ok()?;
                    cap
                }
            };
            entry.capability = capability;
        }
        Some(Self {
            identity,
            capabilities,
            entries,
            status,
            claims,
            publication_started: false,
        })
    }
    pub(crate) fn owner_full_pid(&self) -> u32 {
        self.identity.full_pid()
    }
    pub(crate) fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }
    pub(crate) fn capabilities(&self) -> &[abi::capability::CapToken] {
        &self.capabilities
    }
    pub(crate) fn entries(&self) -> &[abi::pci_irq::Entry] {
        &self.entries
    }
    pub(crate) fn status(&self) -> abi::pci_irq::DiscoveryStatus {
        self.status
    }
    pub(crate) fn revalidate_actual_inventory(&self) -> bool {
        let (current, error) = match firmware_irq_entries() {
            Ok((_, entries)) => (entries, None),
            Err(error) => (heapless::Vec::new(), Some(error)),
        };
        if self.publication_started
            || firmware_irq_status(self.owner_full_pid(), current.len(), error) != self.status
            || current.len() != self.entries.len()
            || self.claims.len() != self.capabilities.len()
        {
            return false;
        }
        // Pure firmware/header query, never another claim/signing attempt.
        if current
            .iter()
            .zip(&self.entries)
            .any(|(current, retained)| {
                let mut current = *current;
                current.capability = retained.capability;
                current != *retained
            })
        {
            return false;
        }
        self.claims
            .iter()
            .zip(&self.capabilities)
            .all(|(held, cap)| {
                held.as_ref().is_some_and(|held| {
                    held.capability() == *cap
                        && held
                            .authority_exact(self.owner_full_pid())
                            .is_some_and(|authority| {
                                crate::cap::verify_with_authority(cap, authority)
                            })
                })
            })
    }
    pub(crate) fn begin_publication(&mut self) {
        self.publication_started = true;
    }
    pub(crate) fn claim(
        &self,
        index: usize,
    ) -> Option<&crate::cap::table::InitialFirmwareIrqClaimV1> {
        self.claims.get(index)?.as_ref()
    }
    pub(crate) fn take_claim(
        &mut self,
        index: usize,
    ) -> Option<crate::cap::table::InitialFirmwareIrqClaimV1> {
        self.claims.get_mut(index)?.take()
    }
}
impl Drop for PreparedInitialFirmwareIrqEndowmentV1 {
    fn drop(&mut self) {
        if self.publication_started {
            // A partial publication cannot roll back remaining RES identities
            // behind the sealed preimage. The boot caller fails before dispatch.
            for claim in &mut self.claims {
                if let Some(claim) = claim.take() {
                    core::mem::forget(claim);
                }
            }
        }
    }
}

fn host() -> Option<EcamHost> {
    DISCOVERY
        .get()?
        .as_ref()
        .ok()
        .map(|inventory| inventory.host)
}

const PCI_COMMAND: u16 = 0x04;
const PCI_BAR0: u16 = 0x10;

const XHCI_CLASS: u8 = 0x0c;
const XHCI_SUBCLASS: u8 = 0x03;
const XHCI_PROG_IF: u8 = 0x30;

static XHCI_MMIO_BASE: AtomicU64 = AtomicU64::new(0);
static NEXT_MMIO: AtomicU64 = AtomicU64::new(0);

#[inline(always)]
fn ecam_addr(bus: u8, dev: u8, func: u8, offset: u16, width: u16) -> Option<u64> {
    host()?.address(bus, dev, func, offset, width).ok()
}

#[inline(always)]
unsafe fn cfg_read32(bus: u8, dev: u8, func: u8, offset: u16) -> u32 {
    let Some(address) = ecam_addr(bus, dev, func, offset, 4) else {
        return u32::MAX;
    };
    unsafe { ptr::read_volatile(phys_to_virt(address) as *const u32) }
}

#[inline(always)]
unsafe fn cfg_write32(bus: u8, dev: u8, func: u8, offset: u16, value: u32) {
    if let Some(address) = ecam_addr(bus, dev, func, offset, 4) {
        unsafe { ptr::write_volatile(phys_to_virt(address) as *mut u32, value) };
    }
}

#[inline(always)]
unsafe fn cfg_read16(bus: u8, dev: u8, func: u8, offset: u16) -> u16 {
    let Some(address) = ecam_addr(bus, dev, func, offset, 2) else {
        return u16::MAX;
    };
    unsafe { ptr::read_volatile(phys_to_virt(address) as *const u16) }
}

#[inline(always)]
unsafe fn cfg_write16(bus: u8, dev: u8, func: u8, offset: u16, value: u16) {
    if let Some(address) = ecam_addr(bus, dev, func, offset, 2) {
        // Native-width write: never replay adjacent STATUS write-one-to-clear bits.
        unsafe { ptr::write_volatile(phys_to_virt(address) as *mut u16, value) };
    }
}

#[inline(always)]
unsafe fn mmio_read32(phys: u64, offset: u64) -> u32 {
    unsafe {
        let addr = phys + offset;
        let ptr = phys_to_virt(addr) as *const u32;
        ptr::read_volatile(ptr)
    }
}

fn read_bar64(bus: u8, dev: u8, func: u8, bar0: u32) -> u64 {
    let mut base = (bar0 & 0xffff_fff0) as u64;
    if (bar0 & 0x6) == 0x4 {
        // 64-bit BAR
        let bar1 = unsafe { cfg_read32(bus, dev, func, PCI_BAR0 + 4) };
        base |= (bar1 as u64) << 32;
    }
    base
}

fn bar_size64(bus: u8, dev: u8, func: u8) -> Option<(u64, bool)> {
    unsafe {
        let orig_lo = cfg_read32(bus, dev, func, PCI_BAR0);
        cfg_write32(bus, dev, func, PCI_BAR0, 0xffff_ffff);
        let size_lo = cfg_read32(bus, dev, func, PCI_BAR0);
        cfg_write32(bus, dev, func, PCI_BAR0, orig_lo);
        if size_lo == 0 || size_lo == 0xffff_ffff {
            return None;
        }
        let is_64 = (size_lo & 0x6) == 0x4;
        let mut size_mask = (size_lo & 0xffff_fff0) as u64;
        let mut size = (!size_mask).wrapping_add(1);
        if is_64 {
            let orig_hi = cfg_read32(bus, dev, func, PCI_BAR0 + 4);
            cfg_write32(bus, dev, func, PCI_BAR0 + 4, 0xffff_ffff);
            let size_hi = cfg_read32(bus, dev, func, PCI_BAR0 + 4);
            cfg_write32(bus, dev, func, PCI_BAR0 + 4, orig_hi);
            let size_mask_hi = size_hi as u64;
            size_mask |= size_mask_hi << 32;
            size = (!size_mask).wrapping_add(1);
        }
        if size == 0 { None } else { Some((size, is_64)) }
    }
}

fn alloc_mmio(size: u64) -> Option<u64> {
    let (start, limit) = host()?.legacy_mmio?;
    let size = size.max(0x1000);
    let align = size.checked_next_power_of_two()?;
    let mut cur = NEXT_MMIO.load(Ordering::Relaxed);
    loop {
        let aligned = cur.max(start).checked_add(align - 1)? & !(align - 1);
        let next = aligned.checked_add(size)?;
        if next > limit {
            return None;
        }
        match NEXT_MMIO.compare_exchange(cur, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => return Some(aligned),
            Err(v) => cur = v,
        }
    }
}

fn log_xhci_regs(mmio_base: u64) {
    if mmio_base == 0 {
        crate::serial_println!("[INIT] USB xHCI BAR0 is zero");
        return;
    }
    if unsafe { !map_device_block_2m(mmio_base) } {
        crate::serial_println!("[INIT] USB xHCI BAR map failed base=0x{:x}", mmio_base);
        return;
    }
    let cap0 = unsafe { mmio_read32(mmio_base, 0x0) };
    let caplen = (cap0 & 0xff) as u8;
    let hci_ver = ((cap0 >> 16) & 0xffff) as u16;
    let hcs1 = unsafe { mmio_read32(mmio_base, 0x4) };
    let max_slots = (hcs1 & 0xff) as u8;
    let max_intrs = ((hcs1 >> 8) & 0x7ff) as u16;
    let max_ports = ((hcs1 >> 24) & 0xff) as u8;
    crate::serial_println!(
        "[INIT] USB xHCI caps len={} ver=0x{:04x} slots={} intrs={} ports={}",
        caplen,
        hci_ver,
        max_slots,
        max_intrs,
        max_ports
    );
}

fn scan_xhci() -> Option<u64> {
    let discovered = host()?;
    // The legacy diagnostic driver has no endpoint binding. It may not set
    // BUS MASTER or claim an aperture on an IOMMU-routed boot inventory.
    if discovered.iommu.is_some() {
        return None;
    }
    // Legacy diagnostic xHCI bootstrap, retained for its existing USB caller.
    // V2 endpoint/domain authority must replace it before device acceptance.
    discovered.legacy_mmio?;
    let inventory = DISCOVERY.get()?.as_ref().ok()?;
    for header in &inventory.headers[..inventory.count] {
        let bus = header.bus;
        let dev = header.device;
        let func = header.function;
        let vendor = header.vendor_id;
        let device = header.device_id;
        let class_code = (header.class_revision >> 24) as u8;
        let subclass = (header.class_revision >> 16) as u8;
        let prog_if = (header.class_revision >> 8) as u8;
        if class_code == XHCI_CLASS && subclass == XHCI_SUBCLASS && prog_if == XHCI_PROG_IF {
            let bar0 = unsafe { cfg_read32(bus, dev, func, PCI_BAR0) };
            let mut mmio = read_bar64(bus, dev, func, bar0);
            if mmio == 0 {
                if let Some((size, is_64)) = bar_size64(bus, dev, func) {
                    if let Some(base) = alloc_mmio(size) {
                        unsafe {
                            cfg_write32(bus, dev, func, PCI_BAR0, (base as u32) | 0x4);
                            if is_64 {
                                cfg_write32(bus, dev, func, PCI_BAR0 + 4, (base >> 32) as u32);
                            }
                        }
                        mmio = base;
                        crate::serial_println!(
                            "[INIT] USB xHCI BAR assigned base=0x{:x} size=0x{:x}",
                            base,
                            size
                        );
                    }
                }
            }
            let cmd = unsafe { cfg_read16(bus, dev, func, PCI_COMMAND) };
            let desired = cmd | 0x0002 | 0x0004; // MEM + BUS MASTER
            if desired != cmd {
                unsafe { cfg_write16(bus, dev, func, PCI_COMMAND, desired) };
            }
            crate::serial_println!(
                "[INIT] USB xHCI pci bus={} dev={} func={} vid=0x{:04x} did=0x{:04x} bar0=0x{:x}",
                bus,
                dev,
                func,
                vendor,
                device,
                mmio
            );
            log_xhci_regs(mmio);
            return Some(mmio);
        }
    }
    None
}

pub fn xhci_mmio_base() -> Option<u64> {
    let cached = XHCI_MMIO_BASE.load(Ordering::Acquire);
    if cached != 0 {
        return Some(cached);
    }
    let mmio = scan_xhci()?;
    XHCI_MMIO_BASE.store(mmio, Ordering::Release);
    Some(mmio)
}

//! A dedicated INTx line and DMA gate for an owned virtio endpoint.
//! The verified target window, line observation and DMA registration remain owned through reset.
use super::{DmaDeviceGatePhase, EndpointDmaDeviceGate, EndpointDmaIdentityV1};
use crate::{Error, Result, bootinfo::BootInfo, cap::Capability};
use abi::{
    endpoint_mmio, iommu_bootinfo as role, pci_irq, virtio_pci_bootinfo::PciTransportEntryV1,
};

#[derive(Clone, Copy)]
pub struct BoundPciEndpoint<const PURPOSE: u32> {
    entry: PciTransportEntryV1<PURPOSE>,
    window: endpoint_mmio::Descriptor,
    irq: pci_irq::Entry,
    pid: u32,
    namespace: u32,
}
impl<const PURPOSE: u32> BoundPciEndpoint<PURPOSE> {
    pub fn entry(&self) -> PciTransportEntryV1<PURPOSE> {
        self.entry
    }

    pub fn window(&self) -> &endpoint_mmio::Descriptor {
        &self.window
    }

    fn verified(
        boot: &BootInfo,
        pid: u32,
        namespace: u32,
        device_id: u16,
        observed: Option<(PciTransportEntryV1<PURPOSE>, endpoint_mmio::Descriptor)>,
    ) -> Result<Option<Self>> {
        let Some((entry, window)) = observed else {
            return Ok(None);
        };
        let grants = boot
            .pci_irq_grants_for_target(pid)?
            .ok_or(Error::PermissionDenied)?;
        let irq = grants.iter().next().ok_or(Error::PermissionDenied)?;
        if grants.header.source_owner != crate::spawn_policy::ORCHESTRATOROS_PID
            || grants.header.count != 1
            || irq.endpoint != entry.endpoint
            || irq.vendor_id != 0x1af4
            || irq.device_id != device_id
            || irq.trigger != 4
            || !unsafe { boot.cap_array() }.contains(&irq.capability)
        {
            return Err(Error::PermissionDenied);
        }
        Ok(Some(Self {
            entry,
            window,
            irq,
            pid,
            namespace,
        }))
    }
}
impl BoundPciEndpoint<{ role::PURPOSE_STORAGE }> {
    pub fn storage(boot: &BootInfo, pid: u32, namespace: u32) -> Result<Option<Self>> {
        Self::verified(
            boot,
            pid,
            namespace,
            0x1042,
            boot.storage_transport_descriptor_for_target(pid, namespace)?,
        )
    }
}
impl BoundPciEndpoint<{ role::PURPOSE_NETWORK }> {
    pub fn network(boot: &BootInfo, pid: u32, namespace: u32) -> Result<Option<Self>> {
        Self::verified(
            boot,
            pid,
            namespace,
            0x1041,
            boot.network_transport_descriptor_for_target(pid, namespace)?,
        )
    }
}
#[derive(Clone, Copy)]
enum IrqState {
    Fresh,
    Unknown,
    Bound(pci_irq::LineObservation),
    Retired(pci_irq::LineObservation),
}

pub struct PollingEndpointDma<const PURPOSE: u32> {
    endpoint: BoundPciEndpoint<PURPOSE>,
    gate: EndpointDmaDeviceGate,
    irq_state: IrqState,
    irq_ring: [u64; 3],
    observation: pci_irq::LineObservation,
}

impl<const PURPOSE: u32> PollingEndpointDma<PURPOSE> {
    pub fn new(endpoint: BoundPciEndpoint<PURPOSE>) -> Self {
        Self {
            endpoint,
            gate: EndpointDmaDeviceGate::new(),
            irq_state: IrqState::Fresh,
            irq_ring: [0; 3],
            observation: pci_irq::LineObservation::default(),
        }
    }

    pub fn activate(&mut self, dma: Capability) -> Result<()> {
        if !matches!(self.irq_state, IrqState::Fresh) {
            return Err(Error::PermissionDenied);
        }
        let endpoint = self.endpoint;
        let identity = EndpointDmaIdentityV1::new(
            endpoint.entry.binding,
            endpoint.entry.endpoint,
            endpoint.entry.endpoint_resource,
            endpoint.entry.endpoint_incarnation,
        )
        .ok_or(Error::PermissionDenied)?;

        // The line is retained for the full DMA lifetime. A network owner
        // can drain and rearm it after processing its used queues.
        self.irq_state = IrqState::Unknown;
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_BIND_IRQ2,
                &endpoint.irq.capability as *const _ as usize,
                64,
                self.irq_ring.as_mut_ptr() as usize,
            )
        };
        let base = 0x0000_0003_3400_0000 + u64::from(endpoint.irq.intid) * 0x20_000;
        if status != 0 || self.irq_ring != [base, base + 4096, base + 8192] {
            return Err(Error::IOError);
        }
        let baseline = self.observe_irq(pci_irq::OBSERVE_LINE)?;
        if baseline.phase != pci_irq::BOUND || baseline.delivered != 0 || baseline.lost != 0 {
            return Err(Error::IOError);
        }
        self.irq_state = IrqState::Bound(baseline);
        self.gate
            .prepare(
                dma,
                endpoint.pid,
                endpoint.namespace,
                identity,
                endpoint.window.address_space_incarnation,
                endpoint.irq,
                baseline,
            )
            .map_err(|_| Error::PermissionDenied)?;
        self.gate.enable().map_err(|_| Error::IOError)?;
        Ok(())
    }

    pub fn irq_receipt(&self) -> Result<Option<pci_irq::LineObservation>> {
        match self.irq_state {
            IrqState::Bound(observed) | IrqState::Retired(observed) => Ok(Some(observed)),
            IrqState::Fresh => Ok(None),
            IrqState::Unknown => Err(Error::IOError),
        }
    }

    pub fn retire_after_reset(&mut self) -> Result<Option<pci_irq::LineObservation>> {
        let baseline = match self.irq_state {
            IrqState::Fresh => return Ok(None),
            IrqState::Retired(receipt) => return Ok(Some(receipt)),
            IrqState::Bound(baseline) => baseline,
            IrqState::Unknown => return Err(Error::IOError),
        };
        if self.gate.phase() != DmaDeviceGatePhase::Fresh {
            self.gate
                .stop_after_reset(true)
                .map_err(|_| Error::IOError)?;
        }
        self.irq_state = IrqState::Unknown;
        let retired = self.observe_irq(pci_irq::RETIRE_LINE)?;
        if retired.phase != pci_irq::RETIRED
            || retired.resource_incarnation != baseline.resource_incarnation
            || retired.address_root != baseline.address_root
            || retired.ring_generation != baseline.ring_generation
        {
            return Err(Error::IOError);
        }
        self.irq_state = IrqState::Retired(retired);
        Ok(Some(retired))
    }

    fn observe_irq(&mut self, operation: u32) -> Result<pci_irq::LineObservation> {
        let endpoint = self.endpoint;
        let request = pci_irq::ControlRequest {
            version: pci_irq::VERSION,
            size: core::mem::size_of::<pci_irq::ControlRequest>() as u16,
            operation,
            capability: endpoint.irq.capability,
        };
        self.observation = pci_irq::LineObservation::default();
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_PCI_IRQ_CONTROL_V1,
                &request as *const _ as usize,
                &mut self.observation as *mut _ as usize,
                0,
            )
        };
        if status == -abi::errno::EBUSY {
            return Err(Error::WouldBlock);
        }
        let observed = self.observation;
        if status != 0
            || !observed.valid()
            || observed.operation != operation
            || observed.owner_pid != endpoint.pid
            || observed.intid != endpoint.irq.intid
            || observed.trigger != endpoint.irq.trigger
        {
            return Err(Error::IOError);
        }
        Ok(observed)
    }
}

#[path = "network_interrupt.rs"]
mod network_interrupt;

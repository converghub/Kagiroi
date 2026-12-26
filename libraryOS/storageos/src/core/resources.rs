use abi::virtio::{BootVirtioDevice, BootVirtioPciConfig};
use alloc::vec::Vec;
use libos_common::cap::{Capability, Rights};
use libos_common::resid::ResId;

#[derive(Clone, Debug, Default)]
pub struct VirtioDeviceResources {
    pub device: BootVirtioDevice,
    pub configs: Vec<BootVirtioPciConfig>,
    pub mmio_caps: Vec<Capability>,
    pub notify_caps: Vec<Capability>,
    pub isr_caps: Vec<Capability>,
    pub dma_caps: Vec<Capability>,
    pub irq_caps: Vec<Capability>,
    pub io_caps: Vec<Capability>,
}

impl VirtioDeviceResources {
    pub fn debug_summary(&self) -> VirtioDebugSummary {
        VirtioDebugSummary {
            device_id: self.device.device_id,
            mmio_caps: self.mmio_caps.len(),
            notify_caps: self.notify_caps.len(),
            isr_caps: self.isr_caps.len(),
            dma_caps: self.dma_caps.len(),
            irq_caps: self.irq_caps.len(),
            io_caps: self.io_caps.len(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VirtioDebugSummary {
    pub device_id: u16,
    pub mmio_caps: usize,
    pub notify_caps: usize,
    pub isr_caps: usize,
    pub dma_caps: usize,
    pub irq_caps: usize,
    pub io_caps: usize,
}

pub fn collect_device_resources(
    devices: &[BootVirtioDevice],
    configs: &[BootVirtioPciConfig],
    caps: &[Capability],
) -> Vec<VirtioDeviceResources> {
    let mut out = Vec::new();
    for device in devices {
        let mut entry = VirtioDeviceResources {
            device: *device,
            configs: collect_configs_for_device(device, configs),
            ..Default::default()
        };
        classify_caps(&mut entry, caps);
        out.push(entry);
    }
    out
}

fn collect_configs_for_device(
    device: &BootVirtioDevice,
    configs: &[BootVirtioPciConfig],
) -> Vec<BootVirtioPciConfig> {
    if device.config_count == 0 {
        return Vec::new();
    }
    let start = device.config_index_base as usize;
    let end = start.saturating_add(device.config_count as usize);
    configs.get(start..end).unwrap_or(&[]).to_vec()
}

fn classify_caps(entry: &mut VirtioDeviceResources, caps: &[Capability]) {
    for cap in caps.iter().copied() {
        let res = ResId(cap.res_id);
        match res.ty() {
            0x3 => entry.mmio_caps.push(cap),
            0x1 => {
                let rights = Rights::from_bits_truncate(cap.rights);
                if rights.contains(Rights::X) {
                    entry.irq_caps.push(cap);
                }
            }
            0x0 => {
                let rights = Rights::from_bits_truncate(cap.rights);
                if rights.contains(Rights::M | Rights::D) && rights.contains(Rights::R | Rights::W)
                {
                    entry.dma_caps.push(cap);
                }
            }
            0x2 => entry.io_caps.push(cap),
            _ => {}
        }
    }
}

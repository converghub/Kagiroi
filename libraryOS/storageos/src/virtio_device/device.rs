use super::bound_endpoint::BoundStorageEndpoint;
use super::transport::PciConfigLayout;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentifyOutcome {
    Completed { data: Vec<u8> },
    Unsupported,
}

#[derive(Clone)]
pub struct VirtioBlkDeviceCtx {
    pub device_id: u16,
    pub layout: PciConfigLayout,
    pub(super) bound: Option<BoundStorageEndpoint>,
}

impl VirtioBlkDeviceCtx {
    pub fn from_resources(res: &VirtioDeviceResources) -> Result<Self> {
        let layout = PciConfigLayout::from_boot_config(&res.configs);

        Ok(Self {
            device_id: res.device.device_id,
            layout,
            bound: None,
        })
    }

    pub(crate) fn from_projected_bootinfo(boot: &BootInfo) -> Result<Option<Self>> {
        Ok(super::bound_endpoint::from_boot(boot)?.map(|bound| Self {
            device_id: 0x1042,
            layout: PciConfigLayout::default(),
            bound: Some(bound),
        }))
    }

    pub fn log_layout(&self) {
        if self.bound.is_some() {
            log_str("[STORAGEOS] virtio-blk layout=projected_pci_window");
            return;
        }
        let mut msg: String<160> = String::new();
        let _ = write!(msg, "[STORAGEOS] virtio-blk did=0x{:04x}", self.device_id);
        if let Some(common) = self.layout.common_cfg {
            let _ = write!(
                msg,
                " common(bar={},off=0x{:x},len=0x{:x})",
                common.bar, common.offset, common.length
            );
        } else {
            let _ = write!(msg, " common(none)");
        }
        if let Some(notify) = self.layout.notify_cfg {
            let _ = write!(
                msg,
                " notify(bar={},off=0x{:x},len=0x{:x},mul={})",
                notify.base.bar,
                notify.base.offset,
                notify.base.length,
                notify.notify_off_multiplier
            );
        }
        if let Some(device_cfg) = self.layout.device_cfg {
            let _ = write!(
                msg,
                " device_cfg(bar={},off=0x{:x},len=0x{:x})",
                device_cfg.bar, device_cfg.offset, device_cfg.length
            );
        }
        log_str(msg.as_str());
    }

    pub fn initialise_runtime(&self, cap_array: &[Capability]) -> Result<VirtioRuntime> {
        VirtioRuntime::initialise(self, cap_array)
    }
}

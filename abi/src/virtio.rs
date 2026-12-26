#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootVirtioHeader {
    pub total_length: u32,
    pub device_count: u16,
    pub config_count: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootVirtioDevice {
    pub vendor_id: u16,
    pub device_id: u16,
    pub subsystem_vendor_id: u16,
    pub subsystem_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision_id: u8,
    pub config_index_base: u16,
    pub config_count: u16,
    pub capability_flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootVirtioPciConfig {
    pub cfg_type: u8,
    pub bar: u8,
    pub id: u8,
    pub reserved0: u8,
    pub offset: u32,
    pub length: u32,
    pub cap_index: u16,
    pub reserved1: u16,
    pub notify_off_multiplier: u32,
    pub reserved2: u32,
}

pub const VIRTIO_PCI_CAP_COMMON_CFG: u8 = 1;
pub const VIRTIO_PCI_CAP_NOTIFY_CFG: u8 = 2;
pub const VIRTIO_PCI_CAP_ISR_CFG: u8 = 3;
pub const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;
pub const VIRTIO_PCI_CAP_PCI_CFG: u8 = 5;
pub const VIRTIO_PCI_CAP_MSIX_CFG: u8 = 11;

pub const VIRTIO_DEVICE_FLAG_HAS_MODERN: u32 = 1 << 0;

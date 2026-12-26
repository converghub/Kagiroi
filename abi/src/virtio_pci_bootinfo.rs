//! Singleton target PCI transport proposals. These copied fields issue no
//! holder, CPU mapping, IRQ, DMA, BME or activation authority.
use crate::{capability::CapToken, iommu_bootinfo as binding};
pub const VERSION: u16 = 1;
pub const WIRE_BYTES: usize = 104;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PciTransportHeaderV1 {
    pub version: u16,
    pub header_size: u16,
    pub entry_size: u16,
    pub flags: u16,
    pub entry_count: u32,
    pub grantor_pid: u32,
    pub target_pid: u32,
    pub target_namespace: u32,
}
impl PciTransportHeaderV1 {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.header_size == 24
            && self.entry_size == 80
            && self.flags == 0
            && self.entry_count == 1
            && crate::proc::exact_pid_identity_is_valid_v1(self.grantor_pid)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.grantor_pid != self.target_pid
            && self.target_namespace != crate::namespace::NAMESPACE_UNBOUND
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PciTransportEntryV1<const PURPOSE: u32> {
    pub binding: CapToken,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_incarnation: u64,
    pub virtual_start: u64,
    pub byte_len: u32,
    pub common_offset: u32,
    pub common_len: u32,
    pub notify_offset: u32,
    pub notify_len: u32,
    pub notify_multiplier: u32,
    pub isr_offset: u32,
    pub isr_len: u32,
    pub device_offset: u32,
    pub device_len: u32,
}
impl<const PURPOSE: u32> PciTransportEntryV1<PURPOSE> {
    pub fn canonical(&self) -> bool {
        let minimum_device_len = match PURPOSE {
            binding::PURPOSE_DISPLAY => 16,
            binding::PURPOSE_STORAGE => 8,
            binding::PURPOSE_NETWORK => 12,
            _ => return false,
        };
        crate::iommu_control::dma_binding_selector_v2_canonical(self.binding)
            && self.endpoint_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource & 0x0fff_ffff != 0
            && self.endpoint_resource != self.binding.res_id
            && self.endpoint_incarnation != 0
            && binding::pci_window_geometry_is_canonical_v1(
                self.virtual_start,
                self.byte_len,
                [
                    (self.common_offset, self.common_len),
                    (self.notify_offset, self.notify_len),
                    (self.isr_offset, self.isr_len),
                    (self.device_offset, self.device_len),
                ],
                minimum_device_len,
            )
    }
    pub fn matches_descriptor(&self, descriptor: &crate::endpoint_mmio::Descriptor) -> bool {
        self.canonical()
            && descriptor.canonical()
            && descriptor.permissions == 3
            && descriptor.endpoint_resource == self.endpoint_resource
            && descriptor.endpoint == self.endpoint
            && descriptor.endpoint_incarnation == self.endpoint_incarnation
            && descriptor.virtual_start == self.virtual_start
            && descriptor.byte_len == u64::from(self.byte_len)
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PciTransportV1<const PURPOSE: u32> {
    pub header: PciTransportHeaderV1,
    pub entry: PciTransportEntryV1<PURPOSE>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PciTransportErrorV1 {
    Header,
    Length,
    Entry,
}
impl<const PURPOSE: u32> PciTransportV1<PURPOSE> {
    pub fn new(
        grantor_pid: u32,
        target_pid: u32,
        namespace: u32,
        entry: PciTransportEntryV1<PURPOSE>,
    ) -> Option<Self> {
        let value = Self {
            header: PciTransportHeaderV1 {
                version: VERSION,
                header_size: 24,
                entry_size: 80,
                flags: 0,
                entry_count: 1,
                grantor_pid,
                target_pid,
                target_namespace: namespace,
            },
            entry,
        };
        value.canonical().then_some(value)
    }
    pub fn canonical(&self) -> bool {
        self.header.canonical() && self.entry.canonical()
    }
    pub fn encode(self) -> [u8; WIRE_BYTES] {
        let mut bytes = [0; WIRE_BYTES];
        unsafe {
            core::ptr::copy_nonoverlapping(
                (&self as *const Self).cast::<u8>(),
                bytes.as_mut_ptr(),
                WIRE_BYTES,
            );
        }
        bytes
    }
    pub fn parse(bytes: &[u8]) -> Result<Self, PciTransportErrorV1> {
        if bytes.len() != WIRE_BYTES {
            return Err(PciTransportErrorV1::Length);
        }
        let value = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Self>()) };
        if !value.header.canonical() {
            return Err(PciTransportErrorV1::Header);
        }
        if !value.entry.canonical() {
            return Err(PciTransportErrorV1::Entry);
        }
        Ok(value)
    }
    pub fn matches_bindings(&self, grants: &binding::BindingGrantsViewV2<'_>) -> bool {
        let h = grants.header;
        self.canonical()
            && self.header.grantor_pid == h.grantor_pid
            && self.header.target_pid == h.target_pid
            && self.header.target_namespace == h.target_namespace
            && (!matches!(PURPOSE, binding::PURPOSE_STORAGE | binding::PURPOSE_NETWORK)
                || h.entry_count == 1)
            && grants.iter().filter(|g| g.purpose == PURPOSE).count() == 1
            && grants
                .for_endpoint(self.entry.endpoint, PURPOSE)
                .is_some_and(|grant| grant.binding == self.entry.binding)
    }
}
pub type GraphicsTransportEntryV1 = PciTransportEntryV1<{ binding::PURPOSE_DISPLAY }>;
pub type GraphicsTransportV1 = PciTransportV1<{ binding::PURPOSE_DISPLAY }>;
pub type NetworkTransportEntryV1 = PciTransportEntryV1<{ binding::PURPOSE_NETWORK }>;
pub type NetworkTransportV1 = PciTransportV1<{ binding::PURPOSE_NETWORK }>;
pub type StorageTransportEntryV1 = PciTransportEntryV1<{ binding::PURPOSE_STORAGE }>;
pub type StorageTransportV1 = PciTransportV1<{ binding::PURPOSE_STORAGE }>;

const _: () = assert!(core::mem::size_of::<PciTransportHeaderV1>() == 24);
const _: () = assert!(core::mem::size_of::<GraphicsTransportEntryV1>() == 80);
const _: () = assert!(core::mem::size_of::<GraphicsTransportV1>() == WIRE_BYTES);

const _: () = assert!(core::mem::size_of::<StorageTransportEntryV1>() == 80);
const _: () = assert!(core::mem::size_of::<StorageTransportV1>() == WIRE_BYTES);

pub mod modern_mmio;
pub mod pci_modern;

pub use modern_mmio::ModernMmioTransport;
pub use pci_modern::PciModernTransport;

use alloc::boxed::Box;
use libos_common::cap::Capability;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    ModernMmio,
    PciModern,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    Unsupported(&'static str),
    MapFailed,
    QueueUnavailable,
    InvalidRights,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeviceInfo {
    pub magic: u32,
    pub version: u32,
    pub device_id: u32,
    pub vendor_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueLayout {
    pub size: u16,
    pub desc: u64,
    pub avail: u64,
    pub used: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PciNotifyAddressErrorV1 {
    BaseUnavailable,
    InvalidMultiplier,
    ArithmeticOverflow,
    OutsideCapabilityWindow,
    MisalignedU16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PciNotifyAddressV1 {
    pub(crate) byte_offset: usize,
    pub(crate) address: usize,
}

/// Canonical virtio 1.x PCI common configuration layout shared by every
/// DisplayOS PCI transport user. Keep this byte-for-byte aligned with the
/// specification; parallel private copies previously allowed offset drift.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VirtioPciCommonCfg {
    pub(crate) device_feature_select: u32,
    pub(crate) device_feature: u32,
    pub(crate) driver_feature_select: u32,
    pub(crate) driver_feature: u32,
    pub(crate) msix_config: u16,
    pub(crate) num_queues: u16,
    pub(crate) device_status: u8,
    pub(crate) config_generation: u8,
    pub(crate) queue_select: u16,
    pub(crate) queue_size: u16,
    pub(crate) queue_msix_vector: u16,
    pub(crate) queue_enable: u16,
    pub(crate) queue_notify_off: u16,
    pub(crate) queue_desc_lo: u32,
    pub(crate) queue_desc_hi: u32,
    pub(crate) queue_avail_lo: u32,
    pub(crate) queue_avail_hi: u32,
    pub(crate) queue_used_lo: u32,
    pub(crate) queue_used_hi: u32,
}

const _: [(); 0x1e] = [(); core::mem::offset_of!(VirtioPciCommonCfg, queue_notify_off)];
const _: [(); 0x20] = [(); core::mem::offset_of!(VirtioPciCommonCfg, queue_desc_lo)];
const _: [(); 0x28] = [(); core::mem::offset_of!(VirtioPciCommonCfg, queue_avail_lo)];
const _: [(); 0x30] = [(); core::mem::offset_of!(VirtioPciCommonCfg, queue_used_lo)];
const _: [(); 0x38] = [(); core::mem::size_of::<VirtioPciCommonCfg>()];

pub(crate) const fn pci_notify_multiplier_valid_v1(multiplier: u32) -> bool {
    multiplier == 0 || (multiplier.is_power_of_two() && multiplier & 1 == 0)
}

/// Validates the complete modern PCI notification address before any pointer
/// is formed. Multiplier zero is legal and selects the capability base.
pub(crate) fn validate_pci_notify_address_v1(
    base: usize,
    capability_len: usize,
    queue_notify_off: u16,
    multiplier: u32,
) -> Result<PciNotifyAddressV1, PciNotifyAddressErrorV1> {
    if base == 0 {
        return Err(PciNotifyAddressErrorV1::BaseUnavailable);
    }
    if !pci_notify_multiplier_valid_v1(multiplier) {
        return Err(PciNotifyAddressErrorV1::InvalidMultiplier);
    }
    let byte_offset = (queue_notify_off as usize)
        .checked_mul(multiplier as usize)
        .ok_or(PciNotifyAddressErrorV1::ArithmeticOverflow)?;
    let relative_end = byte_offset
        .checked_add(core::mem::size_of::<u16>())
        .ok_or(PciNotifyAddressErrorV1::ArithmeticOverflow)?;
    if relative_end > capability_len {
        return Err(PciNotifyAddressErrorV1::OutsideCapabilityWindow);
    }
    let window_end = base
        .checked_add(capability_len)
        .ok_or(PciNotifyAddressErrorV1::ArithmeticOverflow)?;
    let address = base
        .checked_add(byte_offset)
        .ok_or(PciNotifyAddressErrorV1::ArithmeticOverflow)?;
    let address_end = address
        .checked_add(core::mem::size_of::<u16>())
        .ok_or(PciNotifyAddressErrorV1::ArithmeticOverflow)?;
    if address_end > window_end {
        return Err(PciNotifyAddressErrorV1::OutsideCapabilityWindow);
    }
    if address % core::mem::align_of::<u16>() != 0 {
        return Err(PciNotifyAddressErrorV1::MisalignedU16);
    }
    Ok(PciNotifyAddressV1 {
        byte_offset,
        address,
    })
}

/// Exact evidence that a transport-specific queue close reached a state in
/// which the device can no longer consume the queue's DMA buffers.
///
/// Virtio MMIO permits the driver to clear `QueueReady`; modern PCI does not
/// permit writing zero to `queue_enable` and therefore closes a queue only by
/// resetting the device and observing `queue_enable == 0` afterwards. Keeping
/// those mechanisms behind distinct operations prevents a generic boolean
/// from accidentally manufacturing an illegal PCI write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueCloseReceiptV1 {
    queue_index: u16,
    device_reset_confirmed: bool,
}

impl QueueCloseReceiptV1 {
    pub const fn closes_queue(self, queue_index: u16) -> bool {
        self.device_reset_confirmed || self.queue_index == queue_index
    }

    pub const fn device_reset_confirmed(self) -> bool {
        self.device_reset_confirmed
    }
}

pub trait Transport {
    fn kind(&self) -> TransportKind;
    fn device_info(&self) -> Option<DeviceInfo>;
    fn supports_modern(&self) -> bool;
    fn reset(&mut self) -> Result<(), TransportError>;
    fn initialize_interrupt_configuration(&mut self) -> Result<(), TransportError>;
    /// Close any user-space interrupt configuration mutation owned by this
    /// transport instance. Device reset alone does not restore PCI MSI/MSI-X
    /// config space and therefore is not a teardown receipt.
    fn close_interrupt_configuration(&mut self) -> Result<(), TransportError>;
    /// Release only mappings installed and owned by this transport instance.
    fn close_mappings(&mut self) -> Result<(), TransportError>;
    fn status(&self) -> u32;
    fn set_status_bits(&mut self, bits: u32);
    fn read_host_features(&mut self) -> u64;
    fn write_guest_features(&mut self, features: u64);
    fn queue_num_max(&mut self, queue_index: u16) -> Result<u16, TransportError>;
    fn configure_modern_queue(
        &mut self,
        queue_index: u16,
        layout: &QueueLayout,
    ) -> Result<(), TransportError>;
    fn enable_queue_exact(&mut self, queue_index: u16) -> Result<(), TransportError>;
    fn close_queue_exact(
        &mut self,
        queue_index: u16,
    ) -> Result<QueueCloseReceiptV1, TransportError>;
    fn notify_queue(&mut self, queue_index: u16) -> Result<(), TransportError>;
    fn debug_read_isr_status(&mut self) -> Result<u8, TransportError>;
    fn capability(&self) -> Option<Capability>;
    fn ack_interrupt(&mut self) -> Result<(), TransportError>;
}

#[cfg(test)]
mod queue_close_receipt_tests {
    use super::QueueCloseReceiptV1;

    #[test]
    fn queue_local_receipt_requires_exact_identity_but_reset_closes_all_queues() {
        let local = QueueCloseReceiptV1 {
            queue_index: 1,
            device_reset_confirmed: false,
        };
        assert!(local.closes_queue(1));
        assert!(!local.closes_queue(0));

        let reset = QueueCloseReceiptV1 {
            queue_index: 1,
            device_reset_confirmed: true,
        };
        assert!(reset.closes_queue(0));
        assert!(reset.closes_queue(1));
    }
}

#[cfg(test)]
mod pci_notify_address_tests {
    use super::{
        PciNotifyAddressErrorV1, pci_notify_multiplier_valid_v1, validate_pci_notify_address_v1,
    };

    #[test]
    fn zero_or_even_power_of_two_multiplier_is_accepted() {
        for accepted in [0, 2, 4, 8, 1 << 31] {
            assert!(pci_notify_multiplier_valid_v1(accepted));
        }
        for rejected in [1, 3, 6, 12, u32::MAX] {
            assert!(!pci_notify_multiplier_valid_v1(rejected));
            assert_eq!(
                validate_pci_notify_address_v1(0x1000, 0x100, 1, rejected),
                Err(PciNotifyAddressErrorV1::InvalidMultiplier)
            );
        }
        let zero = validate_pci_notify_address_v1(0x1000, 2, u16::MAX, 0)
            .expect("zero multiplier selects capability base");
        assert_eq!(zero.byte_offset, 0);
        assert_eq!(zero.address, 0x1000);
    }

    #[test]
    fn alignment_overflow_and_exact_window_boundary_are_fail_closed() {
        assert_eq!(
            validate_pci_notify_address_v1(0x1001, 8, 0, 0),
            Err(PciNotifyAddressErrorV1::MisalignedU16)
        );
        assert_eq!(
            validate_pci_notify_address_v1(0x1000, 5, 2, 2),
            Err(PciNotifyAddressErrorV1::OutsideCapabilityWindow)
        );
        let boundary = validate_pci_notify_address_v1(0x1000, 6, 2, 2)
            .expect("u16 write ending exactly at capability boundary");
        assert_eq!(boundary.byte_offset, 4);
        assert_eq!(boundary.address, 0x1004);
        assert_eq!(
            validate_pci_notify_address_v1(usize::MAX - 3, 8, 0, 0),
            Err(PciNotifyAddressErrorV1::ArithmeticOverflow)
        );
        assert_eq!(
            validate_pci_notify_address_v1(0, 8, 0, 0),
            Err(PciNotifyAddressErrorV1::BaseUnavailable)
        );
    }
}

pub enum TransportImpl {
    Modern(modern_mmio::ModernMmioTransport),
    Pci(Box<pci_modern::PciModernTransport>),
}

impl TransportImpl {
    pub fn from_modern(inner: modern_mmio::ModernMmioTransport) -> Self {
        Self::Modern(inner)
    }

    pub fn from_pci_modern(inner: pci_modern::PciModernTransport) -> Self {
        Self::Pci(Box::new(inner))
    }
}

impl Transport for TransportImpl {
    fn kind(&self) -> TransportKind {
        match self {
            TransportImpl::Modern(inner) => inner.kind(),
            TransportImpl::Pci(inner) => inner.kind(),
        }
    }

    fn device_info(&self) -> Option<DeviceInfo> {
        match self {
            TransportImpl::Modern(inner) => inner.device_info(),
            TransportImpl::Pci(inner) => inner.device_info(),
        }
    }

    fn supports_modern(&self) -> bool {
        match self {
            TransportImpl::Modern(inner) => inner.supports_modern(),
            TransportImpl::Pci(inner) => inner.supports_modern(),
        }
    }

    fn reset(&mut self) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.reset(),
            TransportImpl::Pci(inner) => inner.reset(),
        }
    }

    fn initialize_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.initialize_interrupt_configuration(),
            TransportImpl::Pci(inner) => inner.initialize_interrupt_configuration(),
        }
    }

    fn close_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.close_interrupt_configuration(),
            TransportImpl::Pci(inner) => inner.close_interrupt_configuration(),
        }
    }

    fn close_mappings(&mut self) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.close_mappings(),
            TransportImpl::Pci(inner) => inner.close_mappings(),
        }
    }

    fn status(&self) -> u32 {
        match self {
            TransportImpl::Modern(inner) => inner.status(),
            TransportImpl::Pci(inner) => inner.status(),
        }
    }

    fn set_status_bits(&mut self, bits: u32) {
        match self {
            TransportImpl::Modern(inner) => inner.set_status_bits(bits),
            TransportImpl::Pci(inner) => inner.set_status_bits(bits),
        }
    }

    fn read_host_features(&mut self) -> u64 {
        match self {
            TransportImpl::Modern(inner) => inner.read_host_features(),
            TransportImpl::Pci(inner) => inner.read_host_features(),
        }
    }

    fn write_guest_features(&mut self, features: u64) {
        match self {
            TransportImpl::Modern(inner) => inner.write_guest_features(features),
            TransportImpl::Pci(inner) => inner.write_guest_features(features),
        }
    }

    fn queue_num_max(&mut self, queue_index: u16) -> Result<u16, TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.queue_num_max(queue_index),
            TransportImpl::Pci(inner) => inner.queue_num_max(queue_index),
        }
    }

    fn configure_modern_queue(
        &mut self,
        queue_index: u16,
        layout: &QueueLayout,
    ) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.configure_modern_queue(queue_index, layout),
            TransportImpl::Pci(inner) => inner.configure_modern_queue(queue_index, layout),
        }
    }

    fn enable_queue_exact(&mut self, queue_index: u16) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.enable_queue_exact(queue_index),
            TransportImpl::Pci(inner) => inner.enable_queue_exact(queue_index),
        }
    }

    fn close_queue_exact(
        &mut self,
        queue_index: u16,
    ) -> Result<QueueCloseReceiptV1, TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.close_queue_exact(queue_index),
            TransportImpl::Pci(inner) => inner.close_queue_exact(queue_index),
        }
    }

    fn notify_queue(&mut self, queue_index: u16) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.notify_queue(queue_index),
            TransportImpl::Pci(inner) => inner.notify_queue(queue_index),
        }
    }

    fn debug_read_isr_status(&mut self) -> Result<u8, TransportError> {
        match self {
            TransportImpl::Modern(_) => Err(TransportError::Unsupported(
                "debug ISR status not available for modern transport",
            )),
            TransportImpl::Pci(inner) => inner.debug_read_isr_status(),
        }
    }

    fn capability(&self) -> Option<Capability> {
        match self {
            TransportImpl::Modern(inner) => inner.capability(),
            TransportImpl::Pci(inner) => inner.capability(),
        }
    }

    fn ack_interrupt(&mut self) -> Result<(), TransportError> {
        match self {
            TransportImpl::Modern(inner) => inner.ack_interrupt(),
            TransportImpl::Pci(inner) => inner.ack_interrupt(),
        }
    }
}

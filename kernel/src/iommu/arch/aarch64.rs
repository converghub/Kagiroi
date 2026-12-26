pub mod fw_cfg;
pub(in crate::iommu) mod virtio;

pub(crate) fn init() {
    match crate::arch::aarch64::pci::prepare_iommu_controller() {
        Ok((bus, device, function, features, queues)) => crate::serial_println!(
            "[IOMMU] controller CPU access bus={} device={} function={} features=0x{:x} queues={} DMA/activation disabled acceptance_eligible=false",
            bus,
            device,
            function,
            features,
            queues
        ),
        Err(reason) => crate::serial_println!(
            "[IOMMU] controller unavailable={:?}; DMA/activation disabled acceptance_eligible=false",
            reason
        ),
    }
    match crate::iommu::authority::initialize() {
        Ok(count) => crate::serial_println!(
            "[IOMMU] retained runtime endpoints={} activation disabled acceptance_eligible=false",
            count
        ),
        Err(error) => crate::serial_println!(
            "[IOMMU] retained runtime unavailable={:?} activation disabled acceptance_eligible=false",
            error
        ),
    }
}

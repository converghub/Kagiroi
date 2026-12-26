//! Device classes the endpoint activation qualifies and binds under one IOMMU
//! Root. The cohort holds the members of every row in table order, and each
//! class keeps its own bindings. A row is libOS policy data: the Kernel
//! authenticates every Root, Endpoint, Domain and Binding the steps name, and
//! no row grants a capability or replaces a Kernel check.

/// virtio-pci modern `VERSION_1 | ACCESS_PLATFORM`: every queue address the
/// driver programs is an IOVA translated through the class's binding.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
const MODERN_ACCESS_PLATFORM: u64 = (1 << 32) | (1 << 33);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EndpointClass {
    pub vendor_id: u16,
    pub device_id: u16,
    /// Members of this class one cohort binds.
    pub count: usize,
    /// Binding purpose recorded in the receiving process's BootInfo.
    pub purpose: u32,
    /// Process that receives this class's binding proposal and transport.
    pub binding_receiver_pid: u32,
    /// Driver features the queue program requires and acknowledges.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub features: u64,
    /// Queue the device uses in ordinary operation.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub data_queue: u16,
    /// Queue whose used-ring write qualifies DMA in the activation windows.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub qualification_queue: u16,
    /// Whether each member needs its sealed PCI IRQ route before readiness.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub irq_required: bool,
}

impl EndpointClass {
    pub(super) const fn matches(&self, vendor_id: u16, device_id: u16) -> bool {
        self.vendor_id == vendor_id && self.device_id == device_id
    }
}

/// virtio-input: exactly two (or no PCI input at all). Input arrives on eventq;
/// the positive and denied windows qualify DMA through one statusq used write.
pub(super) const INPUT: EndpointClass = EndpointClass {
    vendor_id: 0x1af4,
    device_id: 0x1052,
    count: 2,
    purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
    binding_receiver_pid: libos_common::spawn_policy::DISPLAYOS_PID,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    features: MODERN_ACCESS_PLATFORM,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    data_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    qualification_queue: 1,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    irq_required: true,
};

/// virtio-gpu: at most one, after the inputs. Its positive window is one
/// GET_DISPLAY_INFO on controlq; it has no denied window.
pub(super) const GRAPHICS: EndpointClass = EndpointClass {
    vendor_id: 0x1af4,
    device_id: 0x1050,
    count: 1,
    purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
    binding_receiver_pid: libos_common::spawn_policy::DISPLAYOS_PID,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    features: MODERN_ACCESS_PLATFORM,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    data_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    qualification_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    irq_required: true,
};

/// virtio-blk (modern PCI): at most one, after the GPU. Its positive window is
/// one GET_ID on requestq; it has no denied window of its own, because the
/// Kernel seals one window per device. Its activation therefore also needs a
/// denied window the Kernel accepted for another member of the same Root
/// cohort (today input slot 1). The receiver is StorageOS, so its binding goes
/// to the StorageOS plan, never to the Display plan. StorageOS polls its used
/// ring, so no PCI IRQ route is required.
pub(super) const STORAGE: EndpointClass = EndpointClass {
    vendor_id: 0x1af4,
    device_id: 0x1042,
    count: 1,
    purpose: abi::iommu_bootinfo::PURPOSE_STORAGE,
    binding_receiver_pid: libos_common::spawn_policy::STORAGEOS_PID,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    features: MODERN_ACCESS_PLATFORM,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    data_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    qualification_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    irq_required: false,
};

/// Modern virtio-net uses RX queue 0. The one-use qualification
/// submits a receive filter command to controlq with one queue pair.
pub(super) const NETWORK: EndpointClass = EndpointClass {
    vendor_id: 0x1af4,
    device_id: 0x1041,
    count: 1,
    purpose: abi::iommu_bootinfo::PURPOSE_NETWORK,
    binding_receiver_pid: libos_common::spawn_policy::NETWORKOS_PID,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    features: MODERN_ACCESS_PLATFORM | (1 << 17) | (1 << 18),
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    data_queue: 0,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    qualification_queue: 2,
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    irq_required: false,
};

/// Members of the largest cohort, with every row present: two inputs, a GPU
/// and a block device.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) const FULL_COHORT: usize = INPUT.count + GRAPHICS.count + STORAGE.count + NETWORK.count;

/// Rows in table order. The inputs always hold cohort slots `0..INPUT.count`;
/// an optional GPU and an optional block device follow in this order, so a
/// later member's slot depends on which earlier optional members were found.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) const CLASSES: [EndpointClass; 4] = [INPUT, GRAPHICS, STORAGE, NETWORK];

// `append_display_plan` delivers the input and GPU bindings in one Display
// plan, so both rows must name the same receiver.
const _: () = assert!(INPUT.binding_receiver_pid == GRAPHICS.binding_receiver_pid);
// The block device has its own receiver and plan.
const _: () = assert!(STORAGE.binding_receiver_pid != INPUT.binding_receiver_pid);

/// The class whose member occupies cohort `slot` when every optional row is
/// present. Only the exported input-and-GPU roster uses it.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) const fn class_at(slot: usize) -> Option<EndpointClass> {
    let mut first = 0;
    let mut row = 0;
    while row < CLASSES.len() {
        if slot < first + CLASSES[row].count {
            return Some(CLASSES[row]);
        }
        first += CLASSES[row].count;
        row += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cohort_slots_follow_table_order() {
        assert_eq!(class_at(0), Some(INPUT));
        assert_eq!(class_at(INPUT.count - 1), Some(INPUT));
        assert_eq!(class_at(INPUT.count), Some(GRAPHICS));
        assert_eq!(class_at(INPUT.count + GRAPHICS.count), Some(STORAGE));
        assert_eq!(
            class_at(INPUT.count + GRAPHICS.count + STORAGE.count),
            Some(NETWORK)
        );
        assert_eq!(class_at(FULL_COHORT), None);
    }

    #[test]
    fn rows_name_distinct_virtio_modern_devices() {
        assert!(INPUT.matches(0x1af4, 0x1052) && !INPUT.matches(0x1af4, 0x1050));
        assert!(GRAPHICS.matches(0x1af4, 0x1050) && !GRAPHICS.matches(0x1af4, 0x1052));
        assert!(!INPUT.matches(0x1af5, 0x1052));
        assert_ne!(INPUT.purpose, GRAPHICS.purpose);
        for class in CLASSES {
            assert_eq!(
                class.features & MODERN_ACCESS_PLATFORM,
                MODERN_ACCESS_PLATFORM
            );
            assert_eq!(class.irq_required, class == INPUT || class == GRAPHICS);
        }
        assert_ne!(INPUT.data_queue, INPUT.qualification_queue);
    }

    #[test]
    fn storage_row_is_modern_virtio_blk_only_and_names_storageos() {
        assert!(STORAGE.matches(0x1af4, 0x1042));
        // Transitional (legacy) virtio-blk, another vendor and the other rows'
        // devices are not this class.
        for (vendor, device) in [
            (0x1af4, 0x1001),
            (0x1af4, 0x1041),
            (0x1af4, 0x1043),
            (0x1af5, 0x1042),
            (0x1af4, 0x1050),
            (0x1af4, 0x1052),
        ] {
            assert!(!STORAGE.matches(vendor, device), "{vendor:#x}:{device:#x}");
        }
        assert_eq!(STORAGE.count, 1);
        assert_eq!(STORAGE.purpose, abi::iommu_bootinfo::PURPOSE_STORAGE);
        assert_eq!(
            STORAGE.binding_receiver_pid,
            libos_common::spawn_policy::STORAGEOS_PID
        );
        assert_eq!(STORAGE.data_queue, STORAGE.qualification_queue);
        for other in [INPUT, GRAPHICS] {
            assert_ne!(STORAGE.purpose, other.purpose);
            assert_ne!(STORAGE.device_id, other.device_id);
        }
    }
}

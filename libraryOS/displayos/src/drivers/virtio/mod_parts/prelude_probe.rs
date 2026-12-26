use core::cmp::min;
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicUsize, Ordering as AtomicOrdering};
use heapless::Vec as HVec;
use ioos::cap as ioos_cap;
use kagiroi_compat_rt::sys_munmap;
use lazy_static::lazy_static;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::dma::{lease_boot_dma_role, DmaCapabilityRoleV1, DmaManager};
use libos_common::event::{EventRing, ExoEvent, EVENT_TYPE_IRQ};
use libos_common::resid::ResId;
use libos_common::task::WaitSet;
pub use libos_common::virtio::mmio::VirtioMmioRegs;
use crate::util::sync::Mutex;
use transport::{
    ModernMmioTransport, PciModernTransport, QueueLayout, Transport, TransportError,
    TransportImpl,
};

extern crate alloc;
use alloc::vec::Vec;

const MAX_QUEUE_DEPTH: usize = 256;
const INVALID_IRQ_LINE: u32 = u32::MAX;
const VIRTIO_MMIO_MAX_PAGES: usize = 16;
const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;
const VIRTIO_MMIO_VERSION_MODERN: u32 = 2;
const VIRTIO_MMIO_DEVICE_ID_BLOCK: u32 = 2;
const VIRTIO_MMIO_DEVICE_ID_NET: u32 = 1;
const VIRTIO_MMIO_STRIDE: usize = 0x200;
const VIRTIO_MMIO_SLOTS_PER_PAGE: usize = 4096 / VIRTIO_MMIO_STRIDE;
const VIRTIO_MMIO_UVA_STRIDE: usize = VIRTIO_MMIO_MAX_PAGES * 4096;
const VIRTIO_MMIO_UVA_BASE: usize = 0x0000_0003_1000_0000;
const VIRTIO_MMIO_PROBE_UVA_BASE: usize = VIRTIO_MMIO_UVA_BASE + (VIRTIO_MMIO_UVA_STRIDE * 8);
#[cfg(target_arch = "aarch64")]
const AARCH64_VIRTIO_MMIO_BASE_PFN: u32 = (0x0A00_0000u64 >> 12) as u32;
#[cfg(not(target_arch = "aarch64"))]
const AARCH64_VIRTIO_MMIO_BASE_PFN: u32 = 0;
const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
const VIRTIO_BLK_DEVICE_IDS: [u16; 2] = [0x1001, 0x1042];

static BOOT_INFO_PTR: AtomicUsize = AtomicUsize::new(0);
static LAST_FAILED_IRQ_LINE: AtomicU32 = AtomicU32::new(INVALID_IRQ_LINE);
static LAST_REBOUND_IRQ_LINE: AtomicU32 = AtomicU32::new(INVALID_IRQ_LINE);
static BLOCK_DEVICE_PRESENT: AtomicBool = AtomicBool::new(false);

pub fn block_device_present() -> bool {
    BLOCK_DEVICE_PRESENT.load(AtomicOrdering::Acquire)
}

pub fn mmio_device_present(boot_info: *const BootInfo, target_device_id: u32) -> bool {
    let Some(boot) = (unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }) else {
        return false;
    };
    let cap_count = boot.cap_count() as usize;
    if cap_count == 0 {
        return false;
    }
    let caps = unsafe { boot.cap_array() };
    let mut mmio_caps: Vec<Capability> = Vec::new();
    for cap in caps.iter().copied() {
        let res = ResId(cap.res_id);
        if res.ty() == 0x3 {
            mmio_caps.push(cap);
        }
    }
    scan_mmio_caps_for_device(&mmio_caps, target_device_id)
}

pub fn mmio_has_virtio_net(boot_info: *const BootInfo) -> bool {
    mmio_device_present(boot_info, VIRTIO_MMIO_DEVICE_ID_NET)
}

pub fn probe(boot_info: *const BootInfo) {
    let Some(boot) = (unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }) else {
        return;
    };
    BOOT_INFO_PTR.store(boot_info as usize, AtomicOrdering::Release);

    let caps = unsafe { boot.cap_array() };
    let virtio_devices = unsafe { boot.virtio_devices() };
    let virtio_configs = unsafe { boot.virtio_pci_configs() };

    let mut modern_candidate: Option<ModernMmioTransport> = None;
    let mut pci_modern_candidate: Option<PciModernTransport> = None;
    let mut irq_cap: Option<Capability> = None;
    let mut mmio_caps: Vec<Capability> = Vec::new();

    for cap in caps.iter().copied() {
        let res = ResId(cap.res_id);
        let rights_bits = cap.rights;
        match res.ty() {
            0x3 => {
                mmio_caps.push(cap);
            }
            0x1 => {
                let rights = Rights::from_bits_truncate(rights_bits);
                if rights.contains(Rights::X) && irq_cap.is_none() {
                    irq_cap = Some(cap);
                }
            }
            _ => {}
        }
    }

    if DEVICE_INIT.load(AtomicOrdering::Acquire) {
        BLOCK_DEVICE_PRESENT.store(true, AtomicOrdering::Release);
        if let Some(cap) = irq_cap {
            register_irq_cap(cap);
        }
        return;
    }
    let Some(admission) = VirtioBlockInitAdmissionV1::try_acquire() else {
        return;
    };
    if DEVICE_INIT.load(AtomicOrdering::Acquire) {
        BLOCK_DEVICE_PRESENT.store(true, AtomicOrdering::Release);
        if let Some(cap) = irq_cap {
            register_irq_cap(cap);
        }
        return;
    }
    BLOCK_DEVICE_PRESENT.store(false, AtomicOrdering::Release);

    if pci_modern_candidate.is_none() {
        for device in virtio_devices.iter() {
            if device.vendor_id != VIRTIO_VENDOR_ID
                || !VIRTIO_BLK_DEVICE_IDS.contains(&device.device_id)
            {
                continue;
            }
            let base = device.config_index_base as usize;
            let end = base + device.config_count as usize;
            if end > virtio_configs.len() {
                continue;
            }
            let configs_slice = &virtio_configs[base..end];
            match PciModernTransport::try_new(device, configs_slice, caps) {
                Ok(pci) => {
                    pci_modern_candidate = Some(pci);
                    break;
                }
                Err(err) => {
                    crate::serial_println!(
                        "[VIRTIO] PCI modern transport init failed for device_id=0x{:04x}: {:?}",
                        device.device_id,
                        err
                    );
                    if matches!(err, TransportError::MapFailed) {
                        // MapFailed may carry constructor mapping quarantine.
                        // Keep admission closed and forbid both another PCI
                        // candidate and the MMIO fallback.
                        admission.quarantine_constructor_failure();
                        return;
                    }
                }
            }
        }
    }

    if pci_modern_candidate.is_none() && modern_candidate.is_none() && !mmio_caps.is_empty() {
        match find_mmio_block_transport(&mmio_caps) {
            Ok(candidate) => modern_candidate = candidate,
            Err(error) => {
                if matches!(
                    error,
                    VirtioBlockInitFailureV1::MmioDiscoveryUnmapFailed
                ) {
                    admission.quarantine_constructor_failure();
                }
                return;
            }
        }
    }

    let transport = if let Some(pci) = pci_modern_candidate.take() {
        TransportImpl::from_pci_modern(pci)
    } else if let Some(mmio) = modern_candidate.take() {
        TransportImpl::from_modern(mmio)
    } else {
        crate::serial_println!(
            "[VIRTIO] no modern transport candidate found pci_modern=0 modern_mmio=0"
        );
        return;
    };

    let _ = initialize_device(boot_info, caps, transport, irq_cap, admission);
}

//! x86_64 has no IOMMU backend. The kernel reports which one the host asked for
//! and stays disabled, so no device may be given DMA access through it.

pub(in crate::iommu) mod fw_cfg;

use crate::serial_println;
use fw_cfg::{probe_fw_cfg_backend_virtio, probe_fw_cfg_iommu_enabled};

pub(crate) fn init() {
    if !probe_fw_cfg_iommu_enabled() {
        serial_println!("[IOMMU] fw_cfg flag missing -> IOMMU disabled (fail-closed)");
    } else if probe_fw_cfg_backend_virtio() {
        serial_println!(
            "[IOMMU] virtio requested but endpoint/domain authority v2 is unavailable -> disabled acceptance_eligible=false"
        );
    } else {
        serial_println!(
            "[IOMMU] no selectable hardware backend -> disabled (software fallback forbidden)"
        );
    }
}

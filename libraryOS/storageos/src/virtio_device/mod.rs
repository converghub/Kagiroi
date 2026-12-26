use crate::{arch, resources::VirtioDeviceResources};
use alloc::{vec, vec::Vec};
use core::sync::atomic::fence;
use core::{cmp, fmt::Write, ptr};

use heapless::{String, Vec as HVec};
use kagiroi_compat_rt as compat_rt;
use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::dma::{
    STORAGE_BUILD_QUEUE_PAGES_V1, STORAGE_QUEUE_PAGES_V1, StorageQueueLayoutV1,
};
use libos_common::resid::ResId;
use libos_common::{Error, Result};

mod bound_endpoint;
mod device;
mod ops;
mod queue;
mod transport;
mod transport_state;

pub use device::{IdentifyOutcome, VirtioBlkDeviceCtx};
pub use ops::VirtioRuntime;
use queue::VirtioQueue;

pub(super) use transport_state::TransportState;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_T_GET_ID: u32 = 8;
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;
const VIRTIO_BLK_S_UNSUPP: u8 = 2;
pub(crate) const VIRTIO_BLK_SECTOR_SIZE: usize = 512;
// Virtio spec requires VIRTIO_BLK_T_GET_ID requests to provide a 20-byte data buffer.
const STORAGE_IDENT_BUFFER: usize = 20;
const MAX_TEMP_DESC: usize = 3;
// A timeout is an invalidation transition, never a synthetic completion.
const WAIT_SPINS: usize = 2_048;
// Poll locally first, then wait on the registered timer.
const POLLING_SPINS_BEFORE_TIMER_WAIT: usize = 32;
/// The timer's tick is a millisecond, and a disk answers a page in a part of
/// it: look this long before a wait costs the whole tick.
const POLLING_MICROS_BEFORE_TIMER_WAIT: u64 = 300;
const WAIT_FOR_USED_LOG_INTERVAL: usize = 256;
fn log_str(msg: &str) {
    crate::serial::write_line(format_args!("{}", msg));
}

unsafe fn store_split_64(lo: *mut u32, hi: *mut u32, value: u64) {
    unsafe {
        ptr::write_volatile(lo, value as u32);
        ptr::write_volatile(hi, (value >> 32) as u32);
    }
}

unsafe fn load_split_64(lo: *const u32, hi: *const u32) -> u64 {
    unsafe {
        let low = ptr::read_volatile(lo) as u64;
        let high = ptr::read_volatile(hi) as u64;
        (high << 32) | low
    }
}

fn pci_base() -> Result<usize> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(arch::PCI_MMIO_BASE)
    }
    #[cfg(target_arch = "wasm32")]
    {
        Err(Error::NotFound)
    } // Browsers do not supply a PCI BAR mapping.
}

// All negotiated descriptor, available and used rings fit in this prefix,
// independently of the size of the separately maintained request scratch.
const VRING_PAGES: usize = STORAGE_QUEUE_PAGES_V1;
const BULK_QUEUE_PAGES: usize = StorageQueueLayoutV1::BulkBuildVolume.pages();
/// Where the used ring starts. The device is reached only through the modern
/// PCI transport, which takes the three ring addresses one by one, so the used
/// ring needs no page of its own; a cache line keeps the driver-written avail
/// ring and the device-written used ring apart for cache maintenance. The rest
/// of the four standard pages is scratch (29 sectors per request).
const VRING_ALIGNMENT: u32 = 64;
fn vring_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        arch::VRING_UVA_BASE
    }
    #[cfg(target_arch = "wasm32")]
    {
        use libos_common::wasm_window::Window;
        const N: usize = BULK_QUEUE_PAGES * 4096;
        static mut RING: Window<N> = Window([0; N]);
        core::ptr::addr_of_mut!(RING) as usize
    }
}
const VRING_DESC_ENTRY_SIZE: u64 = 16;
const VRING_AVAIL_HEADER: u64 = 4;
const VRING_AVAIL_EVENT: u64 = 2;
const VRING_USED_HEADER: u64 = 4;
const VRING_USED_EVENT: u64 = 2;
const VRING_USED_ENTRY_SIZE: u64 = 8;
const SCRATCH_ALIGN: usize = 512;
/// One request is in flight at a time (`StorageDeviceQueueOwnerV1::in_flight`) and a request
/// takes three descriptors, so a short ring is enough. The rest of the four
/// standard pages is the scratch every request's data passes through: with
/// 16 entries a read moves 29 sectors per device round trip (with 256, 9),
/// which bounds how fast the package store window reads (an exec of a large
/// store executable must finish inside the Kernel's image-replacement wait).
const MAX_QUEUE_DEPTH: usize = 16;

const VIRTIO_STATUS_ACKNOWLEDGE: u32 = 1;
const VIRTIO_STATUS_DRIVER: u32 = 1 << 1;
const VIRTIO_STATUS_DRIVER_OK: u32 = 1 << 2;
const VIRTIO_STATUS_FEATURES_OK: u32 = 1 << 3;
const VIRTIO_BLK_F_FLUSH: u64 = 1 << 9;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
const VIRTIO_F_ACCESS_PLATFORM: u64 = 1 << 33;
/// Device-visible queue addresses are valid only through the registered IOMMU
/// domain, so modern virtio and ACCESS_PLATFORM are one indivisible contract.
const REQUIRED_TRANSPORT_FEATURES: u64 = VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM;
const REQUIRED_STORAGE_FEATURES: u64 = REQUIRED_TRANSPORT_FEATURES | VIRTIO_BLK_F_FLUSH;
const SUPPORTED_FEATURES: u64 = REQUIRED_STORAGE_FEATURES;
#[inline]
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
fn flush_cache_range(ptr: *const u8, len: usize) {
    arch::flush_cache_range(ptr, len);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_queue_dma_role_matches_exact_vring_footprint() {
        assert_eq!(VRING_PAGES, 4);
        assert_eq!(VRING_PAGES, libos_common::dma::STORAGE_QUEUE_PAGES_V1);
    }
}

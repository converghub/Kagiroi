#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;

use crate::dma::{DmaCapabilityLease, DmaManager, DmaRegion};
use crate::fs::BlockDevice;
use crate::{Error, Result};

/// VirtIO ブロックデバイス向けの DMA 管理構造体。
pub struct VirtioBlkDevice<D: BlockDevice> {
    device: D,
    dma: DmaManager,
    queues: Vec<VirtioQueue>,
    features: VirtioBlkFeatures,
}

impl<D: BlockDevice> VirtioBlkDevice<D> {
    pub fn new(device: D) -> Self {
        Self {
            device,
            dma: DmaManager::new(),
            queues: Vec::new(),
            features: VirtioBlkFeatures::empty(),
        }
    }

    pub fn set_features(&mut self, features: VirtioBlkFeatures) {
        self.features = features;
    }

    pub fn features(&self) -> VirtioBlkFeatures {
        self.features
    }

    pub fn register_dma_region(&mut self, lease: DmaCapabilityLease) -> Result<&DmaRegion> {
        let region = self.dma.register_region(lease)?;
        self.device.attach_dma_region(region)?;
        Ok(region)
    }

    pub fn init_queue(&mut self, lease: DmaCapabilityLease, ring_len: usize) -> Result<()> {
        if ring_len == 0 {
            return Err(Error::InvalidArgument);
        }
        self.queues
            .try_reserve_exact(1)
            .map_err(|_| Error::IOError)?;
        let region_id = self.register_dma_region(lease)?.id();
        self.queues.push(VirtioQueue {
            ring_region_id: region_id,
            ring_len,
        });
        Ok(())
    }

    pub fn dma_regions(&self) -> &[DmaRegion] {
        self.dma.regions()
    }

    pub fn queues(&self) -> &[VirtioQueue] {
        &self.queues
    }

    pub fn device(&self) -> &D {
        &self.device
    }

    pub fn into_inner(self) -> (D, DmaManager) {
        (self.device, self.dma)
    }
}

pub struct VirtioQueue {
    pub ring_region_id: u32,
    pub ring_len: usize,
}

impl VirtioQueue {
    pub fn ring_len(&self) -> usize {
        self.ring_len
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug)]
    pub struct VirtioBlkFeatures: u32 {
        const RING_EVENT_IDX = 1 << 29;
        const RING_INDIRECT_DESC = 1 << 28;
    }
}

pub struct VirtioMmioDesc {
    pub base_paddr: u64,
    pub size: u64,
}

pub struct VirtioContext<D: BlockDevice> {
    pub blk: VirtioBlkDevice<D>,
    pub mmio: VirtioMmioDesc,
}

impl<D: BlockDevice> VirtioContext<D> {
    pub fn new(device: D, mmio: VirtioMmioDesc) -> Self {
        Self {
            blk: VirtioBlkDevice::new(device),
            mmio,
        }
    }

    pub fn negotiate_features(&mut self, supported: VirtioBlkFeatures) {
        self.blk.set_features(supported);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::{Capability, Rights};
    use crate::fs::BlockDevice;
    use crate::resid::ResId;
    use std::sync::Mutex;

    struct MockDevice {
        last_attach: Mutex<Vec<u32>>,
    }

    impl MockDevice {
        fn new() -> Self {
            Self {
                last_attach: Mutex::new(Vec::new()),
            }
        }
    }

    impl BlockDevice for MockDevice {
        fn capacity(&self) -> usize {
            0
        }
        fn read_into(&self, _offset: usize, _buf: &mut [u8]) -> bool {
            false
        }
        fn write_at(&self, _offset: usize, _bytes: &[u8]) -> bool {
            false
        }
        fn clear(&self) {}
        fn attach_dma_region(&self, region: &DmaRegion) -> Result<()> {
            if let Ok(mut guard) = self.last_attach.lock() {
                guard.push(region.id());
            }
            Ok(())
        }
    }

    fn dma_page_cap(pfn: u32) -> Capability {
        Capability {
            res_id: ResId::make(0, pfn).0,
            rights: (Rights::R | Rights::W | Rights::M | Rights::D).bits(),
            mac: u64::from(pfn).saturating_add(1),
        }
    }
}

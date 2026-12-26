//! Block-device effects used by the snapshot and file-record code.
//!
//! Production uses the virtio-blk runtime; host tests use a fault-injecting
//! model so the same snapshot/file code is exercised against stops, torn
//! writes and failed flushes.

use abi::storage::workspace_pages::SharedWindow;
use alloc::{borrow::Cow, vec::Vec};
use libos_common::{Error, Result};

/// Source for one block write. Only the device's private DMA range is published.
pub enum BlockWrite<'a> {
    Bytes(&'a [u8]),
    Window {
        window: SharedWindow<'a>,
        offset: usize,
    },
}

impl BlockWrite<'_> {
    pub(crate) fn fits(&self, len: usize) -> bool {
        match self {
            Self::Bytes(data) => len <= data.len(),
            Self::Window { window, offset } => {
                offset
                    .checked_add(len)
                    .is_some_and(|end| end <= window.len_bytes())
                    && (!matches!(window, SharedWindow::Words(_)) || (offset | len) & 7 == 0)
            }
        }
    }

    pub(crate) fn copy_into(&self, dst: &mut [u8]) -> Result<()> {
        match self {
            Self::Bytes(data) => {
                dst.copy_from_slice(data.get(..dst.len()).ok_or(Error::InvalidArgument)?);
                Ok(())
            }
            Self::Window { window, offset } => {
                window.load(*offset, dst).ok_or(Error::InvalidArgument)
            }
        }
    }
}

pub trait BlockIo {
    /// Sectors of the whole device. Only the service's own device supplies it.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn capacity_sectors(&self) -> Result<u64> {
        Err(Error::NotFound)
    }
    /// Maximum contiguous sectors in one read, including request-buffer limits.
    fn max_read_blocks(&self) -> u32 {
        8
    }
    fn max_write_blocks(&self) -> u32 {
        8
    }
    fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>>;
    /// A completed read consumed before the next device operation. Backends
    /// with reusable request storage can lend it for the exclusive borrow.
    fn read_blocks_view(&mut self, lba: u64, blocks: u32) -> Result<Cow<'_, [u8]>> {
        self.read_blocks(lba, blocks).map(Cow::Owned)
    }
    fn write_source(&mut self, lba: u64, blocks: u32, source: BlockWrite<'_>) -> Result<()>;
    fn write_blocks(&mut self, lba: u64, blocks: u32, data: &[u8]) -> Result<()> {
        self.write_source(lba, blocks, BlockWrite::Bytes(data))
    }
    /// Returns only after the device acknowledged a cache flush.
    fn flush(&mut self) -> Result<()>;
}

/// Whether sectors `[lba, lba + blocks)` are on the device. A device that does
/// not say how large it is decides itself.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) fn on_device(io: &dyn BlockIo, lba: u64, blocks: u32) -> bool {
    io.capacity_sectors().map_or(true, |capacity| {
        lba.checked_add(u64::from(blocks))
            .is_some_and(|end| end <= capacity)
    })
}

impl BlockIo for crate::virtio_device::VirtioRuntime {
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn capacity_sectors(&self) -> Result<u64> {
        crate::virtio_device::VirtioRuntime::capacity_sectors(self)
    }

    fn max_read_blocks(&self) -> u32 {
        crate::virtio_device::VirtioRuntime::max_read_blocks(self)
    }
    fn max_write_blocks(&self) -> u32 {
        // Both directions use header, sector-aligned data, and one status byte
        // in the same queue-owned bounce buffer.
        crate::virtio_device::VirtioRuntime::max_read_blocks(self)
    }

    fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>> {
        self.read_blocks_dma_bounce(lba, blocks)
    }

    fn read_blocks_view(&mut self, lba: u64, blocks: u32) -> Result<Cow<'_, [u8]>> {
        self.read_completed_blocks(lba, blocks).map(Cow::Borrowed)
    }

    fn write_source(&mut self, lba: u64, blocks: u32, source: BlockWrite<'_>) -> Result<()> {
        self.write_blocks_from(lba, blocks, source)
    }

    fn flush(&mut self) -> Result<()> {
        self.flush_device()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicU64;

    struct Sized(Option<u64>);

    impl BlockIo for Sized {
        fn capacity_sectors(&self) -> Result<u64> {
            self.0.ok_or(Error::NotFound)
        }
        fn read_blocks(&mut self, _: u64, _: u32) -> Result<Vec<u8>> {
            unreachable!()
        }
        fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
            unreachable!()
        }
        fn flush(&mut self) -> Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn a_range_is_on_the_device_only_up_to_its_last_sector() {
        let disk = Sized(Some(100));
        for (lba, blocks, on) in [
            (0, 100, true),
            (92, 8, true),
            (93, 8, false),
            (100, 1, false),
            (u64::MAX, 1, false),
        ] {
            assert_eq!(on_device(&disk, lba, blocks), on, "{lba}+{blocks}");
        }
        assert!(on_device(&Sized(None), 100, 1));
    }

    #[test]
    fn write_source_checks_the_entire_destination_before_modifying_it() {
        let words = [
            AtomicU64::new(0),
            AtomicU64::new(u64::from_ne_bytes([3; 8])),
        ];
        let window = SharedWindow::Words(&words);
        for offset in [1, 16, usize::MAX] {
            let source = BlockWrite::Window { window, offset };
            let mut dst = [5; 8];
            assert!(!source.fits(dst.len()));
            assert_eq!(source.copy_into(&mut dst), Err(Error::InvalidArgument));
            assert_eq!(dst, [5; 8]);
        }
        let mut dst = [5; 8];
        let short = BlockWrite::Bytes(&[1; 7]);
        assert!(!short.fits(dst.len()));
        assert_eq!(short.copy_into(&mut dst), Err(Error::InvalidArgument));
        assert_eq!(dst, [5; 8]);
        let source = BlockWrite::Window { window, offset: 8 };
        assert!(source.fits(dst.len()));
        assert!(!source.fits(7));
        source.copy_into(&mut dst).unwrap();
        assert_eq!(dst, [3; 8]);
    }
}

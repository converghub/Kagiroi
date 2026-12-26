//! StorageOS owns the device. Its peer can address only logical home pages.
use super::block_io::{BlockIo, BlockWrite};
use abi::storage::{
    StorageOpcode,
    persistent_pages::{self as wire, Control, PageExtent},
    workspace_pages::SharedWindow,
};
use core::sync::atomic::{
    AtomicU8,
    Ordering::{Acquire, Relaxed, Release},
};
use libos_common::{Error, Result};

const BLOCK: usize = abi::storage::build_volume::SECTOR;
type Data = [AtomicU8; wire::PAGE_BYTES];
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const CHANNEL_BASE: usize = 0x0000_0003_2780_0000;

/// A client that got its page asks for the next one at once. Look for that
/// request this long: the service's own wait would cost a tick for each page.
const NEXT_MICROS: u64 = 200;
/// Then the service's other work has its turn.
const PAGES_AT_ONCE: usize = 256;

#[derive(Default)]
pub(crate) struct Provider {
    channel: Option<(&'static Control, &'static Data, PageExtent)>,
    sequence: u64,
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn extent(io: &mut dyn BlockIo) -> Result<PageExtent> {
    let capacity = io.capacity_sectors()?;
    if capacity < wire::FIRST_LBA + 2 * wire::SECTORS_PER_PAGE {
        return Err(Error::NotFound);
    }
    let primary = io.read_blocks(wire::FIRST_LBA, 1)?;
    if primary.len() != BLOCK {
        return Err(Error::IOError);
    }
    if let Some(extent) = PageExtent::from_header(&primary, capacity) {
        return Ok(extent);
    }
    // A different volume at the same extension, or an unpublished desktop
    // upgrade, must not be revived by stale bytes at the backup position.
    if primary[..8] != *wire::MAGIC && primary[..8] != [0; 8] {
        return Err(Error::NotFound);
    }
    let backup = io.read_blocks(wire::FIRST_LBA + wire::SECTORS_PER_PAGE, 1)?;
    PageExtent::from_header(&backup, capacity).ok_or(Error::IOError)
}

fn transfer(
    io: &mut dyn BlockIo,
    extent: PageExtent,
    op: u32,
    page: u32,
    shared: &Data,
) -> Result<()> {
    let op = StorageOpcode::from_raw(op).ok_or(Error::InvalidArgument)?;
    if op == StorageOpcode::Flush {
        return if page == 0 {
            io.flush()
        } else {
            Err(Error::InvalidArgument)
        };
    }
    let base = extent.page_lba(page).ok_or(Error::InvalidArgument)?;
    let max = match op {
        StorageOpcode::Read => io.max_read_blocks(),
        StorageOpcode::Write => io.max_write_blocks(),
        _ => return Err(Error::InvalidArgument),
    };
    if max == 0 {
        return Err(Error::IOError);
    }
    let window = SharedWindow::Bytes(shared);
    let mut offset = 0;
    while offset < wire::SECTORS_PER_PAGE {
        let blocks = (wire::SECTORS_PER_PAGE - offset).min(u64::from(max)) as u32;
        let byte_offset = offset as usize * BLOCK;
        if op == StorageOpcode::Read {
            let bytes = io.read_blocks_view(base + offset, blocks)?;
            if bytes.len() != blocks as usize * BLOCK || window.store(byte_offset, &bytes).is_none()
            {
                return Err(Error::IOError);
            }
        } else {
            io.write_source(
                base + offset,
                blocks,
                BlockWrite::Window {
                    window,
                    offset: byte_offset,
                },
            )?;
        }
        offset += u64::from(blocks);
    }
    Ok(())
}

impl Provider {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub(super) fn attach(
        &mut self,
        caps: &[libos_common::cap::Capability],
        io: &mut dyn BlockIo,
    ) -> Result<()> {
        let caps: &[abi::capability::CapToken; 2] =
            caps.try_into().map_err(|_| Error::InvalidArgument)?;
        let checked = abi::storage::workspace_pages::decode_caps(
            &abi::storage::workspace_pages::encode_caps(caps),
        )
        .ok_or(Error::PermissionDenied)?;
        kagiroi_compat_rt::map_caps_slice(
            &checked,
            CHANNEL_BASE,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        )?;
        // The validated full-page grants remain mapped in this service; both
        // endpoints use atomics for every byte that may be concurrently read.
        let ctrl = unsafe { &*(CHANNEL_BASE as *const Control) };
        let data = unsafe { &*((CHANNEL_BASE + wire::PAGE_BYTES) as *const Data) };
        if ctrl.state.load(Acquire) != 0 {
            return Err(Error::PermissionDenied);
        }
        let extent = extent(io).inspect_err(|_| ctrl.state.store(wire::CLOSED, Release))?;
        ctrl.pages.store(extent.pages(), Relaxed);
        self.channel = Some((ctrl, data, extent));
        ctrl.state.store(wire::IDLE, Release);
        Ok(())
    }

    pub(crate) fn poll(&mut self, io: &mut dyn BlockIo) -> bool {
        if !self.answer(io) {
            return false;
        }
        let mut soon = crate::arch::Soon::micros(NEXT_MICROS);
        let mut answered = 1;
        while answered < PAGES_AT_ONCE && self.channel.is_some() && !soon.passed() {
            if self.answer(io) {
                answered += 1;
                soon = crate::arch::Soon::micros(NEXT_MICROS);
            } else {
                // The client may be waiting for this very CPU.
                #[cfg(all(target_arch = "aarch64", target_os = "none"))]
                let _ = kagiroi_rt::sys::syscall1(abi::syscall::SYS_EXO_YIELD_TO, 0);
            }
        }
        true
    }

    /// Answers the request that is there, if any.
    fn answer(&mut self, io: &mut dyn BlockIo) -> bool {
        let Some((ctrl, data, extent)) = self.channel else {
            return false;
        };
        if ctrl.state.load(Acquire) != wire::REQUEST {
            return false;
        }
        let seq = ctrl.sequence.load(Relaxed);
        if self.sequence.checked_add(1) != Some(seq) {
            self.close();
            return true;
        }
        self.sequence = seq;
        let result = transfer(
            io,
            extent,
            ctrl.operation.load(Relaxed),
            ctrl.page.load(Relaxed),
            data,
        );
        ctrl.result.store(
            match result {
                Ok(()) => 0,
                Err(Error::InvalidArgument) => abi::errno::EINVAL as u32,
                Err(_) => abi::errno::EIO as u32,
            },
            Relaxed,
        );
        // If the client abandoned an uncertain operation, keep the channel closed.
        let _ = ctrl
            .state
            .compare_exchange(wire::REQUEST, wire::REPLY, Release, Relaxed);
        true
    }

    pub(crate) fn close(&mut self) {
        if let Some((ctrl, _, _)) = self.channel.take() {
            ctrl.state.store(wire::CLOSED, Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    use sha2::{Digest, Sha256};

    struct Disk {
        sectors: Vec<u8>,
        writes: Vec<u64>,
        flushes: usize,
    }
    impl BlockIo for Disk {
        fn capacity_sectors(&self) -> Result<u64> {
            Ok((self.sectors.len() / BLOCK) as u64)
        }
        fn max_read_blocks(&self) -> u32 {
            3
        }
        fn max_write_blocks(&self) -> u32 {
            2
        }
        fn read_blocks(&mut self, lba: u64, n: u32) -> Result<Vec<u8>> {
            let i = lba as usize * BLOCK;
            self.sectors
                .get(i..i + n as usize * BLOCK)
                .map(|a| a.to_vec())
                .ok_or(Error::IOError)
        }
        fn write_source(&mut self, lba: u64, n: u32, s: BlockWrite<'_>) -> Result<()> {
            let i = lba as usize * BLOCK;
            s.copy_into(
                self.sectors
                    .get_mut(i..i + n as usize * BLOCK)
                    .ok_or(Error::IOError)?,
            )?;
            self.writes.push(lba);
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn home_pages_limit_every_block_and_recover_a_damaged_primary_without_exposing_other_media() {
        let start = wire::FIRST_LBA as usize * BLOCK;
        let pages = 64;
        let mut disk = Disk {
            sectors: vec![0; start + (pages + 1) * wire::PAGE_BYTES],
            writes: vec![],
            flushes: 0,
        };
        let mut header = [0; BLOCK];
        header[..8].copy_from_slice(wire::MAGIC);
        header[8..12].copy_from_slice(&wire::VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(pages as u32).to_le_bytes());
        let digest = Sha256::digest(&header[..40]);
        header[40..72].copy_from_slice(&digest);
        disk.sectors[start..start + BLOCK].copy_from_slice(&header);
        disk.sectors[start + wire::PAGE_BYTES..start + wire::PAGE_BYTES + BLOCK]
            .copy_from_slice(&header);
        let e = extent(&mut disk).unwrap();
        let data = core::array::from_fn::<_, { wire::PAGE_BYTES }, _>(|_| AtomicU8::new(0x94));
        transfer(&mut disk, e, StorageOpcode::Write as u32, 63, &data).unwrap();
        assert_eq!(disk.writes.len(), 4);
        transfer(&mut disk, e, StorageOpcode::Read as u32, 0, &data).unwrap();
        assert_eq!(data[0].load(Relaxed), b'K');
        assert!(transfer(&mut disk, e, StorageOpcode::Write as u32, 64, &data).is_err());
        assert!(transfer(&mut disk, e, StorageOpcode::Flush as u32, 1, &data).is_err());
        transfer(&mut disk, e, StorageOpcode::Flush as u32, 0, &data).unwrap();
        assert_eq!(disk.flushes, 1);
        assert!(disk.sectors[..start].iter().all(|&b| b == 0));
        assert!(
            disk.sectors[start + pages * wire::PAGE_BYTES..]
                .iter()
                .all(|&b| b == 0)
        );
        disk.sectors[start + 41] ^= 1;
        assert_eq!(extent(&mut disk).unwrap(), e);
        disk.sectors[start..start + 8].copy_from_slice(b"KGWSD001");
        assert!(extent(&mut disk).is_err());
    }
}

//! The package store read window (`abi::storage::store_pages`): StorageOS
//! answers reads of the package store image's region of the desktop disk
//! into a 1 MiB shared window. Its peer (LinuxCompat) can address only bytes
//! of that region: the region starts where the `/home` volume ends (rounded
//! up to 1 MiB, `kagiroi_pkg_format::image_read::desktop_disk_region`) and
//! runs to the end of the disk. Nothing is written through this window.
//!
//! OrchestratorOS projects the pages in the `/home` record, after the two
//! `/home` pages (`store_pages::split_home_record`); `transport` maps them at
//! boot and the service loop polls the provider.

use super::block_io::BlockIo;
use abi::storage::store_pages::{self as wire, Control};
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
use abi::storage::workspace_pages::SharedWindow;
use core::sync::atomic::{
    AtomicU8,
    Ordering::{Acquire, Relaxed, Release},
};

const SECTOR: u64 = 512;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const CHANNEL_BASE: usize = 0x0000_0003_2800_0000;

/// The store region on this disk: its first byte and its length.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) fn region(io: &mut dyn BlockIo) -> Option<(u64, u64)> {
    probe_extent(io).filter(|&(_, len)| len != 0)
}

/// A zero length is conclusive only after validating the /home header.
/// Keep device, size and header errors distinct from a home-only disk.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn probe_extent(io: &mut dyn BlockIo) -> Option<(u64, u64)> {
    use kagiroi_pkg_format::image_read::{desktop_disk_region, desktop_home_header_offset};
    let capacity = io.capacity_sectors().ok()?.checked_mul(SECTOR)?;
    let offset = desktop_home_header_offset();
    // A file-only disk can end where the optional /home header would begin.
    // Avoid issuing an out-of-range request on its live device.
    if offset.checked_add(SECTOR)? > capacity {
        return None;
    }
    let header = io.read_blocks(offset / SECTOR, 1).ok()?;
    let base = desktop_disk_region(&header, capacity)?;
    Some((base, capacity.saturating_sub(base)))
}

/// Fills `window` with `length` bytes at `offset` of the region and returns
/// the result code (`wire::OK` or why not). Only whole sectors are read from
/// the device; only the asked bytes reach the window.
pub(crate) fn serve(
    io: &mut dyn BlockIo,
    region: Option<(u64, u64)>,
    offset: u64,
    length: u32,
    window: &[AtomicU8],
) -> u32 {
    let code = wire::check_request(offset, length, region.map(|(_, len)| len));
    if code != wire::OK {
        return code;
    }
    let Some((base, _)) = region else {
        return wire::NO_REGION;
    };
    if window.len() < length as usize {
        return wire::INVALID;
    }
    let max = u64::from(io.max_read_blocks());
    if max == 0 {
        return wire::IO_ERROR;
    }
    let start = base + offset;
    let end = start + u64::from(length);
    let mut lba = start / SECTOR;
    let last = end.div_ceil(SECTOR);
    while lba < last {
        let blocks = (last - lba).min(max) as u32;
        let Ok(bytes) = io.read_blocks_view(lba, blocks) else {
            return wire::IO_ERROR;
        };
        if bytes.len() as u64 != u64::from(blocks) * SECTOR {
            return wire::IO_ERROR;
        }
        let chunk = lba * SECTOR;
        let from = start.max(chunk);
        let to = end.min(chunk + u64::from(blocks) * SECTOR);
        if copy_in(
            window,
            (from - start) as usize,
            &bytes[(from - chunk) as usize..(to - chunk) as usize],
        )
        .is_none()
        {
            return wire::IO_ERROR;
        }
        lba += u64::from(blocks);
    }
    wire::OK
}

/// Copies `src` into the window at `at`, eight bytes at a time where the
/// window is aligned (the byte-wise `SharedWindow` copy costs about a second
/// per exec of a large store executable). The client reads after the REPLY
/// state is published (release/acquire), never while this runs.
fn copy_in(window: &[AtomicU8], at: usize, src: &[u8]) -> Option<()> {
    use core::sync::atomic::AtomicU64;
    let dst = window.get(at..at.checked_add(src.len())?)?;
    let mut done = 0;
    while done < src.len() && (dst[done..].as_ptr() as usize) % 8 != 0 {
        dst[done].store(src[done], Relaxed);
        done += 1;
    }
    let words = (src.len() - done) / 8;
    // SAFETY: the range is inside `dst`, starts 8-aligned, and every byte of
    // the window is only ever reached through atomics.
    let wide =
        unsafe { core::slice::from_raw_parts(dst[done..].as_ptr() as *const AtomicU64, words) };
    for (word, bytes) in wide.iter().zip(src[done..].chunks_exact(8)) {
        word.store(u64::from_ne_bytes(bytes.try_into().ok()?), Relaxed);
    }
    done += words * 8;
    for (cell, byte) in dst[done..].iter().zip(&src[done..]) {
        cell.store(*byte, Relaxed);
    }
    Some(())
}

/// One provider per boot, serving one request at a time in sequence order.
#[derive(Default)]
pub(crate) struct Provider {
    channel: Option<(&'static Control, &'static [AtomicU8])>,
    region: Option<(u64, u64)>,
    sequence: u64,
    /// The first answered read was written out (the guest's evidence).
    answered_once: bool,
}

impl Provider {
    /// Maps the window's pages (control page first, adjacent CPU-only shared
    /// pages) and serves them.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub(super) fn attach(
        &mut self,
        caps: &[libos_common::cap::Capability],
        io: &mut dyn BlockIo,
    ) -> libos_common::Result<()> {
        use libos_common::Error;
        let shared = abi::syscall::UnmappedRamModeV1::SharedData.rights();
        let adjacent = caps
            .windows(2)
            .all(|pair| pair[0].res_id.checked_add(1) == Some(pair[1].res_id));
        if caps.len() != wire::CHANNEL_PAGES
            || !adjacent
            || caps
                .iter()
                .any(|cap| cap.res_id == 0 || cap.mac == 0 || cap.rights != shared)
        {
            return Err(Error::PermissionDenied);
        }
        kagiroi_compat_rt::map_caps_slice(
            caps,
            CHANNEL_BASE,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        )?;
        // SAFETY: the validated full-page grants stay mapped in this service;
        // both endpoints use atomics for every byte that may be read concurrently.
        let control = unsafe { &*(CHANNEL_BASE as *const Control) };
        let window = unsafe {
            core::slice::from_raw_parts(
                (CHANNEL_BASE + wire::PAGE_BYTES) as *const AtomicU8,
                wire::WINDOW_BYTES,
            )
        };
        // The client is offered the first two pages; it finds the rest here.
        let Some(list) = wire::encode_cap_list(&caps[2..]) else {
            return Err(Error::PermissionDenied);
        };
        if self.serve_channel(control, window, &list, io) {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }

    /// Publishes a mapped channel (the control page and the window), which
    /// must be fresh (state 0): the region, read from this disk's `/home`
    /// header now (a disk without one is served with `NO_REGION` answers),
    /// and the list of the pages after the offered two at the start of the
    /// window, then `magic`. Serving starts when the client has mapped the
    /// window and moved the state to OFFERED (`poll`).
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn serve_channel(
        &mut self,
        control: &'static Control,
        window: &'static [AtomicU8],
        list: &[u8; wire::CAP_LIST_BYTES],
        io: &mut dyn BlockIo,
    ) -> bool {
        if control.state.load(Acquire) != 0
            || control.magic.load(Acquire) != 0
            || window.len() != wire::WINDOW_BYTES
            || SharedWindow::Bytes(window).store(0, list).is_none()
        {
            return false;
        }
        let extent = probe_extent(io);
        let status = match extent {
            Some((_, 0)) => wire::NO_REGION,
            Some(_) => wire::OK,
            None => wire::IO_ERROR,
        };
        self.region = extent.filter(|&(_, len)| len != 0);
        control.version.store(wire::VERSION, Relaxed);
        control.region_status.store(status, Relaxed);
        control
            .region_bytes
            .store(self.region.map_or(0, |(_, len)| len), Relaxed);
        self.channel = Some((control, window));
        control.magic.store(wire::MAGIC, Release);
        true
    }

    /// Another superblock became current: the client looks at them again.
    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(crate) fn switched(&self) {
        if let Some((control, _)) = self.channel {
            control.switches.fetch_add(1, Release);
        }
    }

    pub(crate) fn poll(&mut self, io: &mut dyn BlockIo) -> bool {
        let Some((control, window)) = self.channel else {
            return false;
        };
        let state = control.state.load(Acquire);
        if state == wire::OFFERED {
            // The client holds the whole window: serve it from its next request.
            self.sequence = control.sequence.load(Relaxed);
            serial_println!(
                "[STORAGEOS][STORE_WINDOW] offered generation={} region_bytes={} acceptance_eligible=false",
                control.generation.load(Relaxed),
                control.region_bytes.load(Relaxed)
            );
            let _ = control
                .state
                .compare_exchange(wire::OFFERED, wire::IDLE, Release, Relaxed);
            return true;
        }
        if state != wire::REQUEST {
            return false;
        }
        let sequence = control.sequence.load(Relaxed);
        if self.sequence.checked_add(1) != Some(sequence) {
            self.close();
            return true;
        }
        self.sequence = sequence;
        let length = control.length.load(Relaxed);
        let result = if control.operation.load(Relaxed) == wire::READ {
            serve(
                io,
                self.region,
                control.offset.load(Relaxed),
                length,
                window,
            )
        } else {
            wire::INVALID
        };
        control.result.store(result, Relaxed);
        control
            .filled
            .store(if result == wire::OK { length } else { 0 }, Relaxed);
        control.answered.store(sequence, Relaxed);
        if !self.answered_once {
            self.answered_once = true;
            serial_println!(
                "[STORAGEOS][STORE_WINDOW] first_read offset={} length={} result={} acceptance_eligible=false",
                control.offset.load(Relaxed),
                length,
                result
            );
        }
        // A client that gave up on the request drops this answer before its
        // next one.
        let _ = control
            .state
            .compare_exchange(wire::REQUEST, wire::REPLY, Release, Relaxed);
        true
    }

    pub(crate) fn close(&mut self) {
        if let Some((control, _)) = self.channel.take() {
            control.state.store(wire::CLOSED, Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_core::block_io::BlockWrite;
    use alloc::{boxed::Box, vec, vec::Vec};
    use libos_common::{Error, Result};
    use sha2::{Digest, Sha256};

    struct Disk {
        sectors: Vec<u8>,
        reads: Vec<(u64, u32)>,
    }

    impl BlockIo for Disk {
        fn capacity_sectors(&self) -> Result<u64> {
            Ok((self.sectors.len() as u64) / SECTOR)
        }
        fn max_read_blocks(&self) -> u32 {
            8
        }
        fn max_write_blocks(&self) -> u32 {
            0
        }
        fn read_blocks(&mut self, lba: u64, n: u32) -> Result<Vec<u8>> {
            self.reads.push((lba, n));
            let i = lba as usize * SECTOR as usize;
            self.sectors
                .get(i..i + n as usize * SECTOR as usize)
                .map(<[u8]>::to_vec)
                .ok_or(Error::IOError)
        }
        fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
            Err(Error::PermissionDenied)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// A desktop disk with a 2-page `/home` volume (so the store region
    /// starts at 9 MiB) and `tail` bytes after it, byte `n` of the region
    /// being `n % 251`.
    fn disk(tail: usize) -> Disk {
        use abi::storage::persistent_pages::{FIRST_LBA, MAGIC, VERSION};
        let base = 9usize << 20;
        let mut sectors = vec![0u8; base + tail];
        let mut header = [0u8; 512];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&2u32.to_le_bytes());
        let digest = Sha256::digest(&header[..40]);
        header[40..72].copy_from_slice(&digest);
        let at = FIRST_LBA as usize * 512;
        sectors[at..at + 512].copy_from_slice(&header);
        for (n, byte) in sectors[base..].iter_mut().enumerate() {
            *byte = (n % 251) as u8;
        }
        Disk {
            sectors,
            reads: Vec::new(),
        }
    }

    fn window() -> Box<[AtomicU8]> {
        (0..wire::WINDOW_BYTES).map(|_| AtomicU8::new(0)).collect()
    }

    #[test]
    fn a_file_only_disk_never_reads_the_optional_store_header() {
        let header = kagiroi_pkg_format::image_read::desktop_home_header_offset();
        let mut d = Disk {
            sectors: vec![0; header as usize],
            reads: Vec::new(),
        };
        assert_eq!(region(&mut d), None);
        assert!(d.reads.is_empty());

        d.sectors.resize((header + SECTOR) as usize, 0);
        assert_eq!(region(&mut d), None);
        assert_eq!(d.reads, [(header / SECTOR, 1)]);
    }

    #[test]
    fn reads_inside_the_region_come_back_byte_for_byte_and_others_are_refused() {
        let tail = 3 * wire::WINDOW_BYTES;
        let mut d = disk(tail);
        let r = region(&mut d);
        assert_eq!(r, Some((9 << 20, tail as u64)));
        let w = window();
        // An unaligned read that starts and ends inside sectors.
        assert_eq!(serve(&mut d, r, 1000, 70_000, &w), wire::OK);
        for i in 0..70_000usize {
            assert_eq!(w[i].load(Relaxed), ((1000 + i) % 251) as u8, "byte {i}");
        }
        // A whole window, and the last byte of the region.
        assert_eq!(serve(&mut d, r, 0, wire::WINDOW_BYTES as u32, &w), wire::OK);
        assert_eq!(serve(&mut d, r, tail as u64 - 1, 1, &w), wire::OK);
        assert_eq!(w[0].load(Relaxed), ((tail - 1) % 251) as u8);
        // Every read stayed at or after the region's first sector.
        d.reads.clear();
        assert_eq!(serve(&mut d, r, tail as u64, 1, &w), wire::OUT_OF_RANGE);
        assert_eq!(serve(&mut d, r, tail as u64 - 1, 2, &w), wire::CROSSES_END);
        assert_eq!(serve(&mut d, r, 0, 0, &w), wire::EMPTY);
        assert_eq!(
            serve(&mut d, r, 0, wire::WINDOW_BYTES as u32 + 1, &w),
            wire::TOO_LONG
        );
        assert!(
            d.reads.is_empty(),
            "refused requests must not touch the device"
        );
        // A disk without a /home header has no region.
        let mut bare = Disk {
            sectors: vec![0; 16 << 20],
            reads: Vec::new(),
        };
        assert_eq!(region(&mut bare), None);
        assert_eq!(serve(&mut bare, None, 0, 1, &w), wire::NO_REGION);
    }

    #[test]
    fn only_a_verified_home_extent_can_publish_an_empty_mount() {
        for (tail, corrupt, expected) in [
            (0, false, wire::NO_REGION),
            (0, true, wire::IO_ERROR),
            (512, false, wire::OK),
        ] {
            let mut d = disk(tail);
            if corrupt {
                d.sectors[abi::storage::persistent_pages::FIRST_LBA as usize * 512] ^= 1;
            }
            // SAFETY: every field is an atomic integer, valid when zero.
            let control: &'static Control = Box::leak(Box::new(unsafe { core::mem::zeroed() }));
            let mut p = Provider::default();
            assert!(p.serve_channel(
                control,
                Box::leak(window()),
                &[0; wire::CAP_LIST_BYTES],
                &mut d
            ));
            assert!(!control.store_absent());
            control.state.store(wire::OFFERED, Release);
            assert!(p.poll(&mut d));
            assert_eq!(control.region_status.load(Relaxed), expected);
            assert_eq!(control.store_absent(), expected == wire::NO_REGION);
            assert_eq!(region(&mut d).is_some(), expected == wire::OK);
            p.close();
            assert!(!control.store_absent());
        }
    }

    #[test]
    fn the_provider_answers_in_sequence_and_closes_on_a_skipped_request() {
        let mut d = disk(wire::WINDOW_BYTES);
        // SAFETY: every field of the control page is an atomic or a plain integer; zero is valid.
        let control: &'static Control =
            Box::leak(Box::new(unsafe { core::mem::zeroed::<Control>() }));
        let w: &'static [AtomicU8] = Box::leak(window());
        let mut p = Provider::default();
        let rest: [abi::capability::CapToken; wire::LISTED_CAPS] =
            core::array::from_fn(|i| abi::capability::CapToken {
                res_id: 502 + i as u32,
                rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
                mac: 1,
            });
        let list = wire::encode_cap_list(&rest).unwrap();
        assert!(p.serve_channel(control, w, &list, &mut d));
        // Published, listed, but not served until the client holds the window.
        assert_eq!(control.state.load(Acquire), 0);
        assert_eq!(control.magic.load(Acquire), wire::MAGIC);
        assert_eq!(
            control.region_bytes.load(Relaxed),
            wire::WINDOW_BYTES as u64
        );
        let mut listed = [0u8; wire::CAP_LIST_BYTES];
        SharedWindow::Bytes(w).load(0, &mut listed).unwrap();
        let first = abi::capability::CapToken {
            res_id: 501,
            ..rest[0]
        };
        assert_eq!(wire::decode_cap_list(&listed, first), Some(rest));
        assert!(!p.poll(&mut d), "nothing offered yet");
        // A second publication of the same page is refused.
        assert!(!Provider::default().serve_channel(control, w, &list, &mut d));
        control.generation.store(7, Relaxed);
        control.state.store(wire::OFFERED, Release);
        assert!(p.poll(&mut d));
        assert_eq!(control.state.load(Acquire), wire::IDLE);
        assert!(!p.poll(&mut d), "nothing asked yet");
        let ask = |seq: u64, op: u32, offset: u64, length: u32| {
            control.sequence.store(seq, Relaxed);
            control.operation.store(op, Relaxed);
            control.offset.store(offset, Relaxed);
            control.length.store(length, Relaxed);
            control.state.store(wire::REQUEST, Release);
        };
        ask(1, wire::READ, 10, 5);
        assert!(p.poll(&mut d));
        assert_eq!(control.state.load(Acquire), wire::REPLY);
        assert_eq!(control.result.load(Relaxed), wire::OK);
        assert_eq!(control.filled.load(Relaxed), 5);
        assert_eq!(control.answered.load(Relaxed), 1);
        assert_eq!(w[0].load(Relaxed), 10);
        // A switch of the store is told without a request of the client.
        assert_eq!(control.switches.load(Acquire), 0);
        p.switched();
        assert_eq!(control.switches.load(Acquire), 1);
        assert_eq!(control.state.load(Acquire), wire::REPLY);
        // Not a read.
        ask(2, 2, 0, 5);
        assert!(p.poll(&mut d));
        assert_eq!(control.result.load(Relaxed), wire::INVALID);
        assert_eq!(control.filled.load(Relaxed), 0);
        // A skipped sequence closes the channel for good.
        ask(4, wire::READ, 0, 5);
        assert!(p.poll(&mut d));
        assert_eq!(control.state.load(Acquire), wire::CLOSED);
        ask(5, wire::READ, 0, 5);
        assert!(!p.poll(&mut d));
    }
}

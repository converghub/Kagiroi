//! A private logical page device. The mount can address only the workspace
//! extent of a disk explicitly initialized for this workload.
use super::{
    block_io::{BlockIo, BlockWrite},
    workspace_image::Image,
};
use abi::storage::workspace_image as img;
use abi::{
    linux_workspace::RegionOffer,
    storage::{build_volume::HEADER_LBA, workspace_pages as w},
};
use core::sync::atomic::{AtomicU8, Ordering::*};
use libos_common::{Error, Result};

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const BASE: usize = 0x0000_0003_2700_0000;

#[derive(Default)]
pub(crate) struct Provider {
    attempted: bool,
    image: Option<Image>,
    region: Option<(RegionOffer, usize)>,
    last_sequence: u64,
    read_window_pages: usize,
    write_window_pages: usize,
    word_window: bool,
    request_doorbell: Option<abi::capability::CapToken>,
}

fn control(base: usize) -> &'static w::Control {
    unsafe { &*(base as *const w::Control) }
}
fn page(base: usize) -> &'static [AtomicU8; w::PAGE] {
    unsafe { &*((base + w::PAGE) as *const [AtomicU8; w::PAGE]) }
}

impl Provider {
    pub(super) fn attach(&mut self, io: &mut dyn BlockIo, bytes: &[u8]) -> Result<()> {
        let offer = RegionOffer::decode(bytes).ok_or(Error::InvalidArgument)?;
        let caps = w::decode_caps(&offer.payload).ok_or(Error::InvalidArgument)?;
        if self.region.map(|(current, _)| current) == Some(offer) {
            return Ok(());
        }
        if self.attempted {
            return Err(Error::PermissionDenied);
        }
        let header = io.read_blocks(HEADER_LBA, 1)?;
        if cfg!(feature = "self-host-image-volume") && header.as_slice() == img::header() {
            self.image = Some(Image::open(io)?);
        } else if header.as_slice() != w::media_header() || cfg!(feature = "self-host-image-volume")
        {
            return Err(Error::PermissionDenied);
        }
        self.attempted = true;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        kagiroi_compat_rt::map_caps_slice(
            &caps,
            BASE,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        )?;
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            let _ = caps;
            return Err(Error::PermissionDenied);
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            let c = control(BASE);
            if c.state.load(Acquire) != w::OFFERED
                || c.magic.load(Relaxed) != w::MAGIC
                || c.root_pid.load(Relaxed) != offer.workspace.root_pid
                || c.namespace.load(Relaxed) != offer.workspace.fs_namespace
                || c.generation.load(Relaxed) != offer.workspace.generation
                || c.sequence.load(Relaxed) != 0
            {
                return Err(Error::PermissionDenied);
            }
            self.read_window_pages = 1;
            self.write_window_pages = 1;
            if c.read_window_offer.load(Relaxed) == w::READ_WINDOW_OFFER {
                let extra = c.read_window_caps(caps[1]).ok_or(Error::PermissionDenied)?;
                kagiroi_compat_rt::map_caps_slice(
                    &extra,
                    BASE + 2 * w::PAGE,
                    libos_common::cap::Perm::R | libos_common::cap::Perm::W,
                )?;
                self.read_window_pages = w::READ_WINDOW_PAGES;
                self.write_window_pages = w::READ_WINDOW_PAGES;
                if self.image.is_some() && c.offers_bulk_writes() {
                    let tail = c
                        .bulk_write_caps(extra[w::READ_WINDOW_PAGES - 2])
                        .ok_or(Error::PermissionDenied)?;
                    kagiroi_compat_rt::map_caps_slice(
                        &tail,
                        BASE + (1 + w::READ_WINDOW_PAGES) * w::PAGE,
                        libos_common::cap::Perm::R | libos_common::cap::Perm::W,
                    )?;
                    self.write_window_pages = w::WRITE_WINDOW_PAGES;
                }
            }
            self.word_window = self.read_window_pages == w::READ_WINDOW_PAGES
                && c.word_window_offer.load(Relaxed) == w::WORD_WINDOW;
            c.accepted_word_window
                .store(if self.word_window { w::WORD_WINDOW } else { 0 }, Relaxed);
            c.input_page_map.store(w::INPUT_PAGE_MAP, Relaxed);
            c.accepted_read_pages
                .store(self.read_window_pages as u32, Relaxed);
            c.accepted_write_pages
                .store(self.write_window_pages as u32, Relaxed);
            self.read_window_pages =
                c.acknowledge_bulk_reads(self.read_window_pages, self.write_window_pages);
            c.input_bytes
                .store(self.image.as_ref().map_or(0, |v| v.input().bytes), Relaxed);
            c.slot_count.store(
                if self.image.is_some() {
                    img::IMAGE_SLOTS
                } else {
                    w::SLOTS
                },
                Relaxed,
            );
            // Offer only a rate-limited hint to the admitted LinuxCompat
            // endpoint; device data and checked sequence stay on this region.
            if c.wants_request_doorbell() && abi::proc::is_dynamic_pid_v1(offer.server) {
                use abi::capability::{CapToken, CapabilityDomain};
                let mut event = CapToken::empty();
                if libos_common::eventtx::event_create(&mut event, 8, 8, 0).is_ok() {
                    self.request_doorbell = Some(event);
                    if kagiroi_compat_rt::exo_grant_for_domain(
                        offer.server,
                        &event,
                        CapabilityDomain::PID,
                    )
                    .is_ok()
                    {
                        c.publish_request_doorbell(event);
                    } else {
                        self.retire_request_doorbell();
                    }
                }
            }
            self.region = Some((offer, BASE));
            c.state.store(w::IDLE, Release);
            Ok(())
        }
    }

    fn retire_request_doorbell(&mut self) {
        if let Some(event) = &self.request_doorbell
            && kagiroi_compat_rt::exo_revoke(event).is_ok()
        {
            self.request_doorbell = None;
        }
        // A busy token remains owned until exact retirement or service reap.
        // The closed region never publishes or consumes another I/O request.
    }

    pub(crate) fn close_region(&mut self) {
        if let Some((_, base)) = self.region.take() {
            control(base).state.store(w::CLOSED, Release);
        }
        self.retire_request_doorbell();
    }

    pub(crate) fn poll(&mut self, io: &mut dyn BlockIo) -> bool {
        let Some((offer, shared_base)) = self.region else {
            return false;
        };
        let c = control(shared_base);
        if c.state.load(Acquire) != w::REQUEST {
            return false;
        }
        let sequence = c.sequence.load(Relaxed);
        if self.last_sequence.checked_add(1) != Some(sequence)
            || c.generation.load(Relaxed) != offer.workspace.generation
            || c.root_pid.load(Relaxed) != offer.workspace.root_pid
            || c.namespace.load(Relaxed) != offer.workspace.fs_namespace
        {
            self.close_region();
            return true;
        }
        let op = c.op.load(Relaxed);
        let slot = c.slot.load(Relaxed);
        // This rejection is known to precede any device operation. A caller
        // cannot poison later reads of a committed volume by issuing a write.
        if self.image.as_ref().is_some_and(|image| !image.writable())
            && matches!(op, w::WRITE | w::WRITE_PAGES)
        {
            self.last_sequence = sequence;
            c.error.store(abi::errno::EACCES as i32, Relaxed);
            c.state.store(w::COMPLETE, Release);
            return true;
        }
        let result = match self.image.as_mut() {
            // A peer using the superseded KGR1 read opcodes could otherwise
            // present a multi-page read as BEGIN or MAP. Publication never
            // requests any output pages.
            Some(_)
                if matches!(op, img::BEGIN | img::MAP | img::SEAL)
                    && c.read_window_offer.load(Relaxed) != 0
                    && c.read_count.load(Relaxed) != 0 =>
            {
                Err(Error::InvalidArgument)
            }
            image if matches!(op, w::READ_PAGES | w::READ_INPUT_PAGES | w::WRITE_PAGES) => {
                let extent = match (op, image) {
                    (w::READ_INPUT_PAGES, Some(image)) => Some((
                        img::INPUT_LBA,
                        image.input().bytes.div_ceil(w::PAGE as u64) as u32,
                    )),
                    (w::READ_PAGES | w::WRITE_PAGES, image) => Some((
                        w::DATA_LBA,
                        if image.is_some() {
                            img::IMAGE_SLOTS
                        } else {
                            w::SLOTS
                        },
                    )),
                    _ => None,
                };
                extent
                    .ok_or(Error::PermissionDenied)
                    .and_then(|(base, limit)| {
                        let count = c.read_count.load(Relaxed);
                        let range = if op == w::WRITE_PAGES {
                            w::write_page_range(slot, count, limit, self.write_window_pages)
                        } else {
                            w::granted_page_range(slot, count, limit, self.read_window_pages)
                        }
                        .ok_or(Error::InvalidArgument)?;
                        // The local window size came from a successful mapping of every grant.
                        let start = shared_base + w::PAGE;
                        let bytes = range.len() * w::PAGE;
                        let shared = if self.word_window {
                            w::SharedWindow::Words(unsafe {
                                core::slice::from_raw_parts(
                                    start as *const core::sync::atomic::AtomicU64,
                                    bytes / 8,
                                )
                            })
                        } else {
                            w::SharedWindow::Bytes(unsafe {
                                core::slice::from_raw_parts(start as *const AtomicU8, bytes)
                            })
                        };
                        if op == w::WRITE_PAGES {
                            write_pages(io, base, range, shared)
                        } else {
                            read_pages(io, base, range, shared)
                        }
                    })
            }
            Some(image)
                if matches!(
                    op,
                    img::BEGIN | img::MAP | img::SEAL | img::READ_INPUT | img::READ_PARENT
                ) =>
            {
                image.operation(io, offer.workspace, op, slot, page(shared_base))
            }
            Some(_) if slot >= img::IMAGE_SLOTS => Err(Error::PermissionDenied),
            _ => page_io(io, op, slot, page(shared_base)),
        };
        if result.is_err() {
            // An uncertain device write can still complete. Keep the entire
            // disposable medium quarantined until the VMM is fenced.
            self.close_region();
        } else {
            self.last_sequence = sequence;
            c.error.store(0, Relaxed);
            c.state.store(w::COMPLETE, Release);
        }
        true
    }
}

fn read_pages(
    io: &mut dyn BlockIo,
    base: u64,
    range: core::ops::Range<u32>,
    output: w::SharedWindow,
) -> Result<()> {
    if range.len().checked_mul(w::PAGE) != Some(output.len_bytes()) {
        return Err(Error::InvalidArgument);
    }
    if output.len_bytes() == 0 {
        return Ok(());
    }
    const BLOCKS_PER_PAGE: u32 = (w::PAGE / 512) as u32;
    let max_pages = (io.max_read_blocks() / BLOCKS_PER_PAGE) as usize;
    if max_pages == 0 || range.len() > w::BULK_READ_WINDOW_PAGES {
        return Err(Error::InvalidArgument);
    }
    base.checked_add(u64::from(range.end) * u64::from(BLOCKS_PER_PAGE))
        .ok_or(Error::InvalidArgument)?;
    let mut lba = base + u64::from(range.start) * u64::from(BLOCKS_PER_PAGE);
    let window = max_pages.min(range.len()) * w::PAGE;
    for offset in (0..output.len_bytes()).step_by(window) {
        let length = window.min(output.len_bytes() - offset);
        let blocks = (length / 512) as u32;
        let bytes = io.read_blocks_view(lba, blocks)?;
        if bytes.len() != length {
            return Err(Error::IOError);
        }
        output.store(offset, &bytes).ok_or(Error::InvalidArgument)?;
        lba += u64::from(blocks);
    }
    Ok(())
}

fn write_pages(
    io: &mut dyn BlockIo,
    base: u64,
    range: core::ops::Range<u32>,
    shared: w::SharedWindow,
) -> Result<()> {
    const SECTORS: u32 = (w::PAGE / 512) as u32;
    if range.is_empty()
        || range.len() > w::WRITE_WINDOW_PAGES
        || shared.len_bytes() != range.len() * w::PAGE
    {
        return Err(Error::InvalidArgument);
    }
    let pages = range.len().min((io.max_write_blocks() / SECTORS) as usize);
    if pages == 0 {
        return Err(Error::InvalidArgument);
    }
    base.checked_add(u64::from(range.end) * u64::from(SECTORS))
        .ok_or(Error::InvalidArgument)?;
    let mut lba = base + u64::from(range.start) * u64::from(SECTORS);
    let chunk = pages * w::PAGE;
    for offset in (0..shared.len_bytes()).step_by(chunk) {
        let length = chunk.min(shared.len_bytes() - offset);
        let blocks = (length / 512) as u32;
        io.write_source(
            lba,
            blocks,
            BlockWrite::Window {
                window: shared,
                offset,
            },
        )?;
        lba += u64::from(blocks);
    }
    Ok(())
}

fn page_io(io: &mut dyn BlockIo, op: u32, slot: u32, shared: &[AtomicU8; w::PAGE]) -> Result<()> {
    if slot >= w::SLOTS {
        return Err(Error::InvalidArgument);
    }
    let blocks = (w::PAGE / 512) as u32;
    let lba = w::DATA_LBA + u64::from(slot) * u64::from(blocks);
    match op {
        w::WRITE => io.write_source(
            lba,
            blocks,
            BlockWrite::Window {
                window: w::SharedWindow::Bytes(shared),
                offset: 0,
            },
        ),
        w::READ => read_pages(
            io,
            w::DATA_LBA,
            slot..slot + 1,
            w::SharedWindow::Bytes(shared),
        ),
        w::FLUSH if slot == 0 => io.flush(),
        _ => Err(Error::InvalidArgument),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Device {
        reads: alloc::vec::Vec<u64>,
        short_at: Option<u64>,
    }

    #[test]
    fn shared_read_consumes_the_completed_device_view_before_the_next_request() {
        struct BorrowedDisk {
            scratch: [u8; w::PAGE],
            calls: usize,
            short: bool,
        }
        impl BlockIo for BorrowedDisk {
            fn read_blocks(&mut self, _: u64, _: u32) -> Result<alloc::vec::Vec<u8>> {
                panic!("the workspace requested an owned payload");
            }
            fn read_blocks_view(
                &mut self,
                lba: u64,
                blocks: u32,
            ) -> Result<alloc::borrow::Cow<'_, [u8]>> {
                assert_eq!(blocks, 8);
                self.calls += 1;
                self.scratch.fill(lba as u8);
                let len = self.scratch.len() - usize::from(self.short);
                Ok(alloc::borrow::Cow::Borrowed(&self.scratch[..len]))
            }
            fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
                unreachable!()
            }
            fn flush(&mut self) -> Result<()> {
                unreachable!()
            }
        }
        let mut disk = BorrowedDisk {
            scratch: [0; w::PAGE],
            calls: 0,
            short: false,
        };
        let shared: alloc::vec::Vec<_> = (0..2 * w::PAGE).map(|_| AtomicU8::new(0)).collect();
        let window = w::SharedWindow::Bytes(&shared);
        assert_eq!(read_pages(&mut disk, 80, 4..6, window), Ok(()));
        assert_eq!(disk.calls, 2);
        assert!(shared[..w::PAGE].iter().all(|v| v.load(Relaxed) == 112));
        assert!(shared[w::PAGE..].iter().all(|v| v.load(Relaxed) == 120));
        disk.short = true;
        assert_eq!(
            read_pages(&mut disk, 80, 12..14, window),
            Err(Error::IOError)
        );
        assert_eq!(disk.calls, 3);
        assert_eq!(shared[0].load(Relaxed), 112);
    }

    #[test]
    fn write_window_respects_dma_capacity_and_stops_at_first_device_error() {
        struct Sink {
            limit: u32,
            writes: alloc::vec::Vec<(u64, u32)>,
            fail_at: Option<u64>,
        }
        impl BlockIo for Sink {
            fn max_write_blocks(&self) -> u32 {
                self.limit
            }
            fn read_blocks(&mut self, _: u64, _: u32) -> Result<alloc::vec::Vec<u8>> {
                unreachable!()
            }
            fn flush(&mut self) -> Result<()> {
                unreachable!()
            }
            fn write_source(
                &mut self,
                lba: u64,
                blocks: u32,
                source: BlockWrite<'_>,
            ) -> Result<()> {
                assert!(matches!(source, BlockWrite::Window { .. }));
                let mut bytes = alloc::vec![0; blocks as usize * 512];
                source.copy_into(&mut bytes)?;
                self.writes.push((lba, blocks));
                assert!(blocks <= self.limit);
                assert_eq!(bytes.len(), blocks as usize * 512);
                assert!(
                    bytes
                        .iter()
                        .enumerate()
                        .all(|(i, b)| *b == (lba + (i / 512) as u64) as u8)
                );
                if self.fail_at == Some(lba) {
                    return Err(Error::IOError);
                }
                Ok(())
            }
        }
        let bytes: alloc::vec::Vec<_> = (0..16 * w::PAGE)
            .map(|i| AtomicU8::new((112 + i / 512) as u8))
            .collect();
        let words: alloc::vec::Vec<_> = (0..16 * w::PAGE / 8)
            .map(|i| {
                core::sync::atomic::AtomicU64::new(u64::from_ne_bytes([(112 + i / 64) as u8; 8]))
            })
            .collect();
        let mut disk = Sink {
            limit: 128,
            writes: alloc::vec![],
            fail_at: None,
        };
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Words(&words)),
            Ok(())
        );
        assert_eq!(disk.writes, [(112, 128)]);
        disk.writes.clear();
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&bytes)),
            Ok(())
        );
        assert_eq!(disk.writes, [(112, 128)]);
        let bulk: alloc::vec::Vec<_> = (0..64 * w::PAGE)
            .map(|i| AtomicU8::new((112 + i / 512) as u8))
            .collect();
        disk.writes.clear();
        assert_eq!(
            write_pages(&mut disk, 80, 4..68, w::SharedWindow::Bytes(&bulk)),
            Ok(())
        );
        assert_eq!(
            disk.writes,
            [(112, 128), (240, 128), (368, 128), (496, 128)]
        );
        disk.fail_at = Some(368);
        disk.writes.clear();
        assert_eq!(
            write_pages(&mut disk, 80, 4..68, w::SharedWindow::Bytes(&bulk)),
            Err(Error::IOError)
        );
        assert_eq!(disk.writes, [(112, 128), (240, 128), (368, 128)]);
        disk.fail_at = None;
        disk.limit = 41;
        disk.writes.clear();
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&bytes)),
            Ok(())
        );
        assert_eq!(disk.writes, [(112, 40), (152, 40), (192, 40), (232, 8)]);
        disk.fail_at = Some(152);
        disk.writes.clear();
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&bytes)),
            Err(Error::IOError)
        );
        assert_eq!(disk.writes, [(112, 40), (152, 40)]);
        disk.writes.clear();
        assert_eq!(
            write_pages(
                &mut disk,
                u64::MAX - 120,
                4..20,
                w::SharedWindow::Bytes(&bytes)
            ),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&bytes[1..])),
            Err(Error::InvalidArgument)
        );
        disk.limit = 7;
        assert_eq!(
            write_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&bytes)),
            Err(Error::InvalidArgument)
        );
        assert!(disk.writes.is_empty());
    }
    #[test]
    fn device_window_batches_whole_pages_without_reading_past_the_extent() {
        struct Bulk {
            sectors: u32,
            reads: alloc::vec::Vec<(u64, u32)>,
            short: bool,
        }
        impl BlockIo for Bulk {
            fn max_read_blocks(&self) -> u32 {
                self.sectors
            }
            fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<alloc::vec::Vec<u8>> {
                assert!(blocks <= self.sectors);
                self.reads.push((lba, blocks));
                let len = blocks as usize * 512 - usize::from(self.short);
                Ok((0..len).map(|i| (lba + (i / 512) as u64) as u8).collect())
            }
            fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
                unreachable!()
            }
            fn flush(&mut self) -> Result<()> {
                unreachable!()
            }
        }
        let result: alloc::vec::Vec<_> = (0..16 * w::PAGE).map(|_| AtomicU8::new(0)).collect();
        let mut disk = Bulk {
            sectors: 128,
            reads: alloc::vec![],
            short: false,
        };
        assert_eq!(
            read_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&result)),
            Ok(())
        );
        assert_eq!(disk.reads, [(112, 128)]);
        assert!(
            result
                .iter()
                .enumerate()
                .all(|(i, cell)| cell.load(Relaxed) == (112 + i / 512) as u8)
        );
        disk.sectors = 41;
        disk.reads.clear();
        assert_eq!(
            read_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&result)),
            Ok(())
        );
        assert_eq!(disk.reads, [(112, 40), (152, 40), (192, 40), (232, 8)]);
        let words: alloc::vec::Vec<_> = (0..16 * w::PAGE / 8)
            .map(|_| core::sync::atomic::AtomicU64::new(0))
            .collect();
        let window = w::SharedWindow::Words(&words);
        disk.reads.clear();
        assert_eq!(read_pages(&mut disk, 80, 4..20, window), Ok(()));
        assert_eq!(disk.reads, [(112, 40), (152, 40), (192, 40), (232, 8)]);
        let mut readback = alloc::vec![0; window.len_bytes()];
        window.load(0, &mut readback).unwrap();
        assert!(
            readback
                .iter()
                .enumerate()
                .all(|(i, &b)| b == (112 + i / 512) as u8)
        );
        let large: alloc::vec::Vec<_> = (0..64 * w::PAGE).map(|_| AtomicU8::new(0)).collect();
        let mut wide = Bulk {
            sectors: 512,
            reads: alloc::vec![],
            short: false,
        };
        read_pages(&mut wide, 80, 4..68, w::SharedWindow::Bytes(&large)).unwrap();
        assert_eq!(wide.reads, [(112, 512)]);
        for (index, value) in large.iter().enumerate() {
            assert_eq!(value.load(Relaxed), (112 + index / 512) as u8);
        }
        wide.sectors = 128;
        wide.reads.clear();
        read_pages(&mut wide, 80, 4..68, w::SharedWindow::Bytes(&large)).unwrap();
        assert_eq!(wide.reads, [(112, 128), (240, 128), (368, 128), (496, 128)]);
        disk.short = true;
        disk.reads.clear();
        result.iter().for_each(|cell| cell.store(255, Relaxed));
        assert_eq!(
            read_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&result)),
            Err(Error::IOError)
        );
        assert_eq!(disk.reads, [(112, 40)]);
        assert!(result.iter().all(|cell| cell.load(Relaxed) == 255));
        disk.reads.clear();
        assert_eq!(
            read_pages(
                &mut disk,
                u64::MAX - 120,
                4..20,
                w::SharedWindow::Bytes(&result)
            ),
            Err(Error::InvalidArgument)
        );
        disk.sectors = 7;
        assert_eq!(
            read_pages(&mut disk, 80, 4..20, w::SharedWindow::Bytes(&result)),
            Err(Error::InvalidArgument)
        );
        assert!(disk.reads.is_empty());
    }
    impl BlockIo for Device {
        fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<alloc::vec::Vec<u8>> {
            assert_eq!(blocks, 8);
            self.reads.push(lba);
            let size = if self.short_at == Some(lba) {
                w::PAGE - 1
            } else {
                w::PAGE
            };
            Ok(alloc::vec![(lba / 8) as u8; size])
        }
        fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
            unreachable!()
        }
        fn flush(&mut self) -> Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn batch_reads_exact_device_pages_and_stops_on_a_short_page() {
        let mut disk = Device {
            reads: alloc::vec![],
            short_at: None,
        };
        let result: alloc::vec::Vec<_> = (0..3 * w::PAGE).map(|_| AtomicU8::new(0)).collect();
        assert_eq!(
            read_pages(&mut disk, 80, 4..7, w::SharedWindow::Bytes(&result)),
            Ok(())
        );
        assert_eq!(disk.reads, [112, 120, 128]);
        for (index, page) in result.chunks_exact(w::PAGE).enumerate() {
            assert!(page.iter().all(|b| b.load(Relaxed) == 14 + index as u8));
        }
        disk.reads.clear();
        assert_eq!(
            read_pages(
                &mut disk,
                80,
                4..7,
                w::SharedWindow::Bytes(&result[..w::PAGE])
            ),
            Err(Error::InvalidArgument)
        );
        assert!(disk.reads.is_empty());
        disk.short_at = Some(120);
        assert_eq!(
            read_pages(&mut disk, 80, 4..7, w::SharedWindow::Bytes(&result)),
            Err(Error::IOError)
        );
        assert_eq!(disk.reads, [112, 120]);
    }
}

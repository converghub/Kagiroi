// Private borrowed ranges of one authenticated DMA registration. No allocation,
// registration, capability split or additional device mapping occurs here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GpuBackingViewV1 {
    layout: GpuDmaBackingLayoutV1,
    cpu_base: usize,
    dma_base: u64,
}
impl GpuBackingViewV1 {
    fn new(
        layout: GpuDmaBackingLayoutV1,
        cpu_base: usize,
        dma_base: u64,
        pages: u64,
    ) -> Option<Self> {
        let bytes = layout.total_pages().checked_mul(4096)?;
        if cpu_base == 0
            || cpu_base % 4096 != 0
            || dma_base % 4096 != 0
            || pages != u64::try_from(layout.total_pages()).ok()?
            || cpu_base.checked_add(bytes).is_none()
            || dma_base.checked_add(u64::try_from(bytes).ok()?).is_none()
        {
            return None;
        }
        Some(Self {
            layout,
            cpu_base,
            dma_base,
        })
    }
    fn queue_cpu(self) -> usize {
        self.cpu_base + self.layout.queue_offset()
    }
    fn queue_dma(self) -> u64 {
        self.dma_base + (self.layout.queue_offset()) as u64
    }

    /// Keep the single DMA registration intact, but bound the transient
    /// mapping transaction (page receipts, capability checks and leaves).
    /// Nothing may touch the mapping until *all* chunks are confirmed.
    /// On any error the caller retains the whole region, including the
    /// confirmed prefix and the batch with unknown completion.
    fn map_pages<T>(
        self,
        caps: &[T],
        mut map: impl FnMut(&[T], usize) -> isize,
    ) -> Result<(), (usize, isize)> {
        if caps.len() != self.layout.total_pages() {
            return Err((0, -abi::errno::EINVAL));
        }
        let mut mapped = 0;
        for batch in caps.chunks(1024) {
            // new() checked the end of the complete mapping.
            let rc = map(batch, self.cpu_base + mapped * 4096);
            if rc != 0 {
                return Err((mapped, rc));
            }
            mapped += batch.len();
        }
        Ok(())
    }
}

// Both bases refer to the queue subrange, including a nonzero framebuffer
// prefix exactly once. Reject underflow/overflow/out-of-range before writes.
fn queue_dma_address_v1(queue_cpu: u64, queue_dma: u64, cpu: u64, bytes: u64) -> Option<u64> {
    let offset = cpu.checked_sub(queue_cpu)?;
    if bytes == 0 || offset.checked_add(bytes)? > (VRING_PAGES * 4096) as u64 {
        return None;
    }
    queue_dma.checked_add(offset)?.checked_add(bytes)?;
    queue_dma.checked_add(offset)
}

unsafe fn copy_gpu_staging_rect_v1(
    layout: GpuDmaBackingLayoutV1,
    source: usize,
    staging: usize,
    idle: bool,
    rect: VirtioGpuRect,
) -> bool {
    let (width, height, stride) = layout.dimensions();
    unsafe {
        copy_gpu_staging_rows_v1(
            (width, height),
            (source, stride),
            (staging, stride),
            idle,
            rect,
        )
    }
}

/// Copy `rect` of a `width`x`height` picture between two buffers that each
/// have their own row length. The software framebuffer keeps the rows it was
/// reserved with; an output made for a smaller display has rows exactly as
/// long as its width. Each side is `(base, stride_bytes)` and holds `height`
/// rows; nothing outside `rect` is read or written.
unsafe fn copy_gpu_staging_rows_v1(
    (width, height): (u32, u32),
    (source, source_stride): (usize, u32),
    (staging, staging_stride): (usize, u32),
    idle: bool,
    rect: VirtioGpuRect,
) -> bool {
    let row = u64::from(width) * 4;
    if width == 0
        || height == 0
        || u64::from(source_stride) < row
        || u64::from(staging_stride) < row
        || source_stride % 4 != 0
        || staging_stride % 4 != 0
    {
        return false;
    }
    let extent =
        |stride: u32| usize::try_from(u64::from(stride) * u64::from(height - 1) + row).ok();
    let (Some(source_bytes), Some(staging_bytes)) = (extent(source_stride), extent(staging_stride))
    else {
        return false;
    };
    let Some(source_end) = source.checked_add(source_bytes) else {
        return false;
    };
    let Some(staging_end) = staging.checked_add(staging_bytes) else {
        return false;
    };
    let Some(x_end) = rect.x.checked_add(rect.width) else {
        return false;
    };
    let Some(y_end) = rect.y.checked_add(rect.height) else {
        return false;
    };
    if !idle
        || source == 0
        || staging == 0
        || rect.width == 0
        || rect.height == 0
        || x_end > width
        || y_end > height
        || source < staging_end && staging < source_end
    {
        return false;
    }
    for row in rect.y..y_end {
        let column = rect.x as usize * 4;
        unsafe {
            ptr::copy_nonoverlapping(
                (source + row as usize * source_stride as usize + column) as *const u8,
                (staging + row as usize * staging_stride as usize + column) as *mut u8,
                rect.width as usize * 4,
            );
        }
    }
    fence(Ordering::SeqCst);
    true
}

// Source and cache pitches may differ and neither row is required to be
// word-aligned. Reduce whole words, including the alpha byte, then the tail.
fn same_row(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let (a, tail_a) = a.as_chunks::<8>();
    let (b, tail_b) = b.as_chunks::<8>();
    tail_a == tail_b
        && a.iter().zip(b).fold(0u64, |diff, (x, y)| {
            diff | (u64::from_ne_bytes(*x) ^ u64::from_ne_bytes(*y))
        }) == 0
}

/// Intersect a software damage report with actual changes to the retained
/// desktop. Windows can invalidate a large area without touching this layer.
/// Compare whole rows first, then trim unchanged blocks on either edge.
/// The source is the software mapping, never the device's scanout.
unsafe fn retained_desktop_damage(
    (width, height): (u32, u32),
    (source, source_stride): (usize, u32),
    (prior, stride): (&[u8], u32),
    rect: VirtioGpuRect,
) -> Result<Option<VirtioGpuRect>, virgl_composition::Error> {
    use virgl_composition::Error;
    let right = rect.x.checked_add(rect.width).ok_or(Error::Geometry)?;
    let bottom = rect.y.checked_add(rect.height).ok_or(Error::Geometry)?;
    if source == 0
        || rect.width == 0
        || rect.height == 0
        || right > width
        || bottom > height
        || u64::from(width) * 4 > u64::from(source_stride.min(stride))
        || (height as usize)
            .checked_mul(source_stride as usize)
            .and_then(|bytes| source.checked_add(bytes))
            .is_none()
        || u64::from(height) * u64::from(stride) > prior.len() as u64
    {
        return Err(Error::Geometry);
    }
    let column = rect.x as usize * 4;
    let bytes = rect.width as usize * 4;
    let mut changed = None;
    for y in rect.y..bottom {
        let start = y as usize * stride as usize + column;
        let old = &prior[start..start + bytes];
        let row = unsafe {
            core::slice::from_raw_parts(
                (source + y as usize * source_stride as usize + column) as *const u8,
                bytes,
            )
        };
        if same_row(row, old) {
            continue;
        }
        const BLOCK: usize = 64;
        let mut blocks = row.chunks(BLOCK).zip(old.chunks(BLOCK));
        let first = blocks
            .position(|(new, old)| !same_row(new, old))
            .ok_or(Error::Geometry)?;
        let last = blocks
            .rposition(|(new, old)| !same_row(new, old))
            .map_or(first, |n| first + 1 + n);
        let x = rect.x + (first * BLOCK / 4) as u32;
        let end = rect.x + (bytes.min((last + 1) * BLOCK) / 4) as u32;
        let span = VirtioGpuRect {
            x,
            y,
            width: end - x,
            height: 1,
        };
        changed = Some(changed.map_or(span, |r| union_rect(r, span)));
    }
    Ok(changed)
}

/// Check equal rows a word at a time. Give the compiler a reduction
/// over complete texels for long equal rows. OR keeps every differing bit,
/// including alpha. Most changed runs differ at the first pixel.
#[inline]
fn same_texels(a: &[u32], b: &[u32]) -> bool {
    a.len() == b.len()
        && a.first() == b.first()
        && a.iter().zip(b).fold(0u32, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// The retained flag is valid only for a tile known to have been submitted
/// at this location. A new placement must upload even identical CPU bytes.
pub(crate) fn stage_atlas_row(
    old: &mut [u32],
    row: &[u32],
    retained: bool,
) -> Option<core::ops::Range<usize>> {
    let mut span = 0..row.len();
    if retained {
        if same_texels(old, row) {
            return None;
        }
        span.start = old.iter().zip(row).position(|(a, b)| a != b)?;
        span.end = 1 + old.iter().zip(row).rposition(|(a, b)| a != b)?;
    }
    old[span.clone()].copy_from_slice(&row[span.clone()]);
    Some(span)
}

// Both the copy and its subsequent digest must fit the actual attachment.
// An otherwise valid pitch alone does not establish the last row's extent.
fn scanout_extent_fits(width: u32, height: u32, pitch: u32, bytes: u32) -> bool {
    let row = u64::from(width) * 4;
    width > 0
        && height > 0
        && row <= u64::from(pitch)
        && u64::from(height - 1) * u64::from(pitch) + row <= u64::from(bytes)
}

impl GpuRuntime {
    fn staging_terminal_quiescent(&mut self) -> bool {
        if self.composition_blocks_legacy() {
            return false;
        }
        match &self.controlq_state {
            GpuControlqStateV1::Idle => true,
            GpuControlqStateV1::Completed { transaction, .. }
                if transaction.submission.completion_mode
                    == GpuControlqCompletionModeV1::Synchronous =>
            {
                if self.read_bound_completed_response().type_ == 0 {
                    return false;
                }
                self.controlq_state = GpuControlqStateV1::Idle;
                true
            }
            _ => false,
        }
    }
    fn copy_framebuffer_damage_to_staging(&mut self, rect: VirtioGpuRect) -> bool {
        // Only an already-validated synchronous terminal can be retired here.
        // Async/InFlight/unknown/Held never loses custody or permits a write.
        if self.fb_bpp != 4
            || !scanout_extent_fits(self.fb_w, self.fb_h, self.fb_pitch, self.fb_bytes)
            || !self.staging_terminal_quiescent()
        {
            return false;
        }
        let Some(source) = framebuffer::fb_base_uva() else {
            return false;
        };
        unsafe {
            self.stage_desktop(
                source,
                self.fb_base_uva,
                self.fb_bytes as usize,
                matches!(self.controlq_state, GpuControlqStateV1::Idle),
                rect,
            )
        }
    }
    fn split_output(&self) -> bool {
        virgl_composition::raster::SPLIT && self.render_path == GpuRenderPathV1::DawnBackdrop
    }
    fn desktop_extent(&self) -> (u32, u32) {
        if self.split_output() {
            virgl_composition::raster::BOOT
        } else {
            (self.fb_w, self.fb_h)
        }
    }
    // Only for the CPU mapping of the fixed-size UHD diagnostic. Keep the
    // software allocation separate from the device backing reservation.
    fn boot_mapping_bytes() -> Option<usize> {
        use virgl_composition::raster;
        let info = framebuffer::fb_info()?;
        if (info.width, info.height) != raster::BOOT
            || info.pitch != raster::PITCH
            || info.bpp != 32
        {
            return None;
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            framebuffer::fb_base_uva()?;
            let len = framebuffer::fb_caps()?.len().checked_mul(4096)?;
            (len == raster::BYTES).then_some(len)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        None
    }
    /// A private desktop cache has no device ownership. Clip and validate both
    /// dimensions before copying a damage box from the stable software surface.
    fn cache_desktop(&self, out: &mut [u8], rect: VirtioGpuRect) -> bool {
        use virgl_composition::raster;
        let Some(source) = framebuffer::fb_base_uva() else {
            return false;
        };
        if !self.split_output() {
            return unsafe {
                self.stage_desktop(source, out.as_mut_ptr() as usize, out.len(), true, rect)
            };
        }
        if (self.fb_w, self.fb_h) != raster::OUTPUT
            || self.fb_pitch != raster::PITCH * raster::SCALE
            || self.fb_bytes as usize != raster::BYTES * 9
            || Self::boot_mapping_bytes() != Some(raster::BYTES)
            || out.len() != raster::BYTES
        {
            return false;
        }
        let Some([x, y, width, height]) =
            raster::logical_damage([rect.x, rect.y, rect.width, rect.height])
        else {
            return false;
        };
        unsafe {
            copy_gpu_staging_rows_v1(
                raster::BOOT,
                (source, raster::PITCH),
                (out.as_mut_ptr() as usize, raster::PITCH),
                true,
                VirtioGpuRect {
                    x,
                    y,
                    width,
                    height,
                },
            )
        }
    }
    // Caller holds the original surface and exclusive staging range until
    // the copy finishes. The pre-composition present path expands here.
    unsafe fn stage_desktop(
        &self,
        source: usize,
        out: usize,
        len: usize,
        idle: bool,
        rect: VirtioGpuRect,
    ) -> bool {
        use virgl_composition::raster;
        if len != self.fb_bytes as usize
            || !scanout_extent_fits(self.fb_w, self.fb_h, self.fb_pitch, self.fb_bytes)
        {
            return false;
        }
        if self.split_output() {
            let Some(bytes) = Self::boot_mapping_bytes() else {
                return false;
            };
            if (self.fb_w, self.fb_h) != raster::OUTPUT
                || Some(source) != framebuffer::fb_base_uva()
            {
                return false;
            }
            return unsafe {
                raster::expand(
                    (source, self.software_stride(), bytes),
                    (out, self.fb_pitch, len),
                    idle,
                    [rect.x, rect.y, rect.width, rect.height],
                )
            };
        }
        unsafe {
            copy_gpu_staging_rows_v1(
                (self.fb_w, self.fb_h),
                (source, self.software_stride()),
                (out, self.fb_pitch),
                idle,
                rect,
            )
        }
    }
    /// The row length of the software framebuffer the desktop draws into: the
    /// one reserved at boot. `fb_pitch` is the row length of the output, which
    /// is shorter once the GPU renderer shows a smaller display.
    fn software_stride(&self) -> u32 {
        if self.split_output() {
            return virgl_composition::raster::PITCH;
        }
        self.backing
            .map_or(self.fb_pitch, |backing| backing.layout.dimensions().2)
    }
}

#[cfg(test)]
mod backing_contract_tests {
    use super::*;
    #[test]
    fn equal_rows_include_unaligned_edges_alpha_and_the_last_half_word() {
        let a = [0x23; 137];
        for len in 0..=130 {
            let mut b = a;
            assert!(same_row(&a[1..1 + len], &b[3..3 + len]));
            for at in 0..len {
                b[3 + at] ^= 0x80;
                assert!(!same_row(&a[1..1 + len], &b[3..3 + len]));
                b[3 + at] ^= 0x80;
            }
        }
        assert!(!same_row(&a[1..], &a[2..]));
        assert!(!same_texels(&[0, 1, 1], &[0, 2, 2]));
    }

    #[test]
    fn atlas_only_reuses_pixels_of_a_submitted_tile_and_copies_both_ends() {
        let mut tile = [1, 2, 3, 4, 5];
        assert_eq!(
            stage_atlas_row(&mut tile, &[1, 2, 3, 4, 5], false),
            Some(0..5)
        );
        assert_eq!(stage_atlas_row(&mut tile, &[1, 2, 3, 4, 5], true), None);
        assert_eq!(
            stage_atlas_row(&mut tile, &[1, 6, 3, 7, 5], true),
            Some(1..4)
        );
        assert_eq!(tile, [1, 6, 3, 7, 5]);
        assert_eq!(
            stage_atlas_row(&mut tile, &[1, 6, 3, 7, 8], true),
            Some(4..5)
        );
    }

    #[test]
    fn window_only_damage_keeps_the_desktop_and_trims_real_changes_across_pitches() {
        let (width, height) = (2560u32, 1440u32);
        let stride = width * 4;
        let pitch = stride + 128;
        let prior = alloc::vec![17u8; (stride * height) as usize];
        let mut software = alloc::vec![17u8; (pitch * height) as usize];
        let rect = VirtioGpuRect {
            x: 10,
            y: 11,
            width: 2203,
            height: 850,
        };
        let check = |src: &[u8], damage| unsafe {
            retained_desktop_damage(
                (width, height),
                (src.as_ptr() as usize, pitch),
                (&prior, stride),
                damage,
            )
        };
        software[12 * pitch as usize + 3] = 15;
        assert!(check(&software, rect).unwrap().is_none());
        software[(12 * pitch + 4 * 26) as usize] = 16;
        let one = check(&software, rect).unwrap().unwrap();
        assert_eq!([one.x, one.y, one.width, one.height], [26, 12, 16, 1]);
        software[(12 * pitch + 4 * 2213 - 1) as usize] = 0;
        software[(860 * pitch + 4 * 10) as usize] = 18;
        let many = check(&software, rect).unwrap().unwrap();
        assert_eq!(
            [many.x, many.y, many.width, many.height],
            [10, 12, 2203, 849]
        );
        assert!(
            check(
                &software,
                VirtioGpuRect {
                    x: u32::MAX,
                    ..rect
                }
            )
            .is_err()
        );
        assert!(check(&software, VirtioGpuRect { height, ..rect }).is_err());
    }
    #[test]
    fn uhd_mapping_is_contiguous_bounded_and_stops_at_first_unknown_result() {
        let layout = GpuDmaBackingLayoutV1::with_resource_pages(3840, 2160, 15360, 18724).unwrap();
        let view = GpuBackingViewV1::new(layout, 0x340000000, 0x88000000, 26826).unwrap();
        let pages: alloc::vec::Vec<_> = (0..layout.total_pages()).collect();
        let mut next = 0;
        view.map_pages(&pages, |batch, dest| {
            assert!(batch.len() <= 1024);
            assert_eq!(dest, view.cpu_base + 4096 * next);
            for page in batch {
                assert_eq!(*page, next);
                next += 1;
            }
            0
        })
        .unwrap();
        assert_eq!(next, layout.total_pages());
        for stop in [0, 1024, 26 * 1024] {
            let mut calls = 0;
            assert_eq!(
                view.map_pages(&pages, |batch, _| {
                    calls += 1;
                    if batch[0] == stop { -1 } else { 0 }
                }),
                Err((stop, -1))
            );
            assert_eq!(calls, 1 + stop / 1024);
        }
        assert!(view.map_pages(&pages[1..], |_, _| unreachable!()).is_err());
    }

    #[test]
    fn check_last_staging_row_before_any_transfer() {
        assert!(scanout_extent_fits(3, 2, 16, 28));
        assert!(scanout_extent_fits(3, 2, 12, 24));
        assert!(!scanout_extent_fits(3, 2, 16, 27));
        assert!(!scanout_extent_fits(3, 2, 8, 28));
        assert!(!scanout_extent_fits(3, 0, 16, 28));
        assert!(!scanout_extent_fits(1, u32::MAX, u32::MAX, u32::MAX));
    }
    #[test]
    fn actual_queue_setup_uses_the_borrowed_queue_cpu_and_dma_bases() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1280, 720, 5120).unwrap();
        let view = GpuBackingViewV1::new(layout, 0x328000000, 0x88000000, 902).unwrap();
        let (desc, avail, used, request, response, dma_req, dma_resp) =
            layout_vring(view.queue_cpu(), view.queue_dma());
        let size = usize::from(GPU_QUEUE_SIZE);
        let mut ranges = [
            (desc as usize, 16 * size),
            (avail as usize, 6 + 2 * size),
            (used as usize, 6 + 8 * size),
            (request as usize, GPU_REQUEST_BYTES),
            (response as usize, GPU_RESPONSE_BYTES),
        ];
        ranges.sort_unstable();
        for (i, (start, bytes)) in ranges.into_iter().enumerate() {
            assert!(start >= view.queue_cpu());
            let next = ranges
                .get(i + 1)
                .map_or(view.queue_cpu() + VRING_PAGES * 4096, |r| r.0);
            assert!(start + bytes <= next);
        }
        for (cpu, dma, len) in [
            (request, dma_req, GPU_REQUEST_BYTES),
            (response, dma_resp, GPU_RESPONSE_BYTES),
        ] {
            assert_eq!(
                queue_dma_address_v1(
                    view.queue_cpu() as u64,
                    view.queue_dma(),
                    cpu as u64,
                    len as u64
                ),
                Some(dma)
            );
        }
        let mut common: VirtioPciCommonCfg = unsafe { core::mem::zeroed() };
        common.queue_size = GPU_QUEUE_SIZE;
        assert_eq!(
            setup_queue(
                &mut common,
                view.queue_cpu() as u64,
                view.queue_dma(),
                desc as u64,
                avail as u64,
                used as u64
            ),
            GPU_QUEUE_SIZE
        );
        assert_eq!(
            common.queue_desc_lo as u64 | (common.queue_desc_hi as u64) << 32,
            view.queue_dma()
        );
        assert_eq!(
            common.queue_used_lo as u64 | (common.queue_used_hi as u64) << 32,
            view.queue_dma() + (used as u64 - view.queue_cpu() as u64)
        );
        common.queue_select = 77;
        assert_eq!(
            setup_queue(
                &mut common,
                view.cpu_base as u64,
                view.queue_dma(),
                desc as u64,
                avail as u64,
                used as u64
            ),
            0
        );
        assert_eq!(common.queue_select, 77);
    }
    #[test]
    fn queue_subrange_uses_nonzero_framebuffer_prefix_once_and_rejects_wrong_bases() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(1280, 720, 5120).unwrap();
        let view = GpuBackingViewV1::new(layout, 0x328000000, 0x88000000, 902).unwrap();
        assert_eq!(view.queue_cpu(), 0x328000000 + 900 * 4096);
        assert_eq!(view.queue_dma(), 0x88000000 + 900 * 4096);
        assert_eq!(
            queue_dma_address_v1(
                view.queue_cpu() as u64,
                view.queue_dma(),
                view.queue_cpu() as u64 + 4096,
                64
            ),
            Some(view.queue_dma() + 4096)
        );
        assert_eq!(
            queue_dma_address_v1(
                view.queue_cpu() as u64,
                view.queue_dma(),
                view.cpu_base as u64,
                16
            ),
            None
        );
        assert_eq!(
            queue_dma_address_v1(
                view.queue_cpu() as u64,
                view.queue_dma(),
                view.queue_cpu() as u64 + 8192,
                1
            ),
            None
        );
        assert!(GpuBackingViewV1::new(layout, view.cpu_base, view.dma_base, 901).is_none());
        assert!(GpuBackingViewV1::new(layout, usize::MAX & !4095, view.dma_base, 902).is_none());
        assert!(queue_dma_address_v1(4096, u64::MAX - 1, 4096, 8).is_none());
    }
    #[test]
    fn staging_damage_copy_preserves_padding_and_no_write_while_inflight_or_invalid() {
        let layout = GpuDmaBackingLayoutV1::for_framebuffer(3, 2, 16).unwrap();
        let source: [u8; 32] = core::array::from_fn(|i| i as u8);
        let mut dest = [0xa5u8; 32];
        let rect = VirtioGpuRect {
            x: 1,
            y: 0,
            width: 2,
            height: 2,
        };
        assert!(unsafe {
            copy_gpu_staging_rect_v1(
                layout,
                source.as_ptr() as usize,
                dest.as_mut_ptr() as usize,
                true,
                rect,
            )
        });
        for i in 0..32 {
            assert_eq!(
                dest[i],
                if i % 16 >= 4 && i % 16 < 12 {
                    source[i]
                } else {
                    0xa5
                }
            );
        }
        let before = dest;
        assert!(!unsafe {
            copy_gpu_staging_rect_v1(
                layout,
                source.as_ptr() as usize,
                dest.as_mut_ptr() as usize,
                false,
                rect,
            )
        });
        assert!(!unsafe {
            copy_gpu_staging_rect_v1(
                layout,
                source.as_ptr() as usize,
                dest.as_mut_ptr() as usize,
                true,
                VirtioGpuRect {
                    x: 2,
                    y: 0,
                    width: 2,
                    height: 1,
                },
            )
        });
        assert!(!unsafe {
            copy_gpu_staging_rect_v1(
                layout,
                dest.as_ptr() as usize,
                dest.as_mut_ptr() as usize,
                true,
                rect,
            )
        });
        assert_eq!(dest, before);
    }
    #[test]
    fn rows_of_a_padded_framebuffer_reach_an_output_with_tight_rows() {
        // 3x2 pixels: the source has 16-byte rows, the output 12-byte rows.
        let source: [u8; 32] = core::array::from_fn(|i| i as u8);
        let mut dest = [0xa5u8; 24];
        let whole = VirtioGpuRect {
            x: 0,
            y: 0,
            width: 3,
            height: 2,
        };
        let copy = |dest: &mut [u8; 24], rect| unsafe {
            copy_gpu_staging_rows_v1(
                (3, 2),
                (source.as_ptr() as usize, 16),
                (dest.as_mut_ptr() as usize, 12),
                true,
                rect,
            )
        };
        assert!(copy(&mut dest, whole));
        assert_eq!(&dest[..12], &source[..12]);
        assert_eq!(&dest[12..], &source[16..28]);
        // A part: only its pixels change.
        let mut part = [0xa5u8; 24];
        assert!(copy(
            &mut part,
            VirtioGpuRect {
                x: 1,
                y: 1,
                width: 2,
                height: 1,
            }
        ));
        assert!(part[..16].iter().all(|byte| *byte == 0xa5));
        assert_eq!(&part[16..], &source[20..28]);
        // Outside the picture, a row shorter than the picture, or a size of
        // nothing: no write.
        let before = part;
        for rect in [
            VirtioGpuRect {
                x: 2,
                y: 0,
                width: 2,
                height: 1,
            },
            VirtioGpuRect {
                x: 0,
                y: 1,
                width: 1,
                height: 2,
            },
        ] {
            assert!(!copy(&mut part, rect));
        }
        assert!(!unsafe {
            copy_gpu_staging_rows_v1(
                (3, 2),
                (source.as_ptr() as usize, 8),
                (part.as_mut_ptr() as usize, 12),
                true,
                whole,
            )
        });
        assert!(!unsafe {
            copy_gpu_staging_rows_v1(
                (0, 2),
                (source.as_ptr() as usize, 16),
                (part.as_mut_ptr() as usize, 12),
                true,
                whole,
            )
        });
        assert_eq!(part, before);
    }
}

/// A backing failure of the GPU renderer, with the source line that found
/// it: several unrelated limits (heap, DMA ranges, texture rows) share the
/// one error value, and the size of the display decides which is met first.
#[cold]
fn backing_site(line: u32) -> virgl_composition::Error {
    crate::serial_println!("[GUI][GPU] backing failure at gpu source line {}", line);
    virgl_composition::Error::Backing
}

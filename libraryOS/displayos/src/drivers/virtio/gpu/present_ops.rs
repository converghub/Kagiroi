const GUEST_FRAME_DIGEST_SOURCE_FRAMEBUFFER_PRESENT_DAMAGE: u32 = 2;
const GUEST_FRAME_DIGEST_FLAG_PRESENTED: u32 = 1 << 0;

/// Poll the previous async flush before the shell changes its surface again.
pub(crate) fn animation_frame_ready() -> bool {
    if !is_healthy() || !PRESENT_ASYNC {
        return true;
    }
    let Some(mut lifecycle) = GPU_LIFECYCLE.try_lock() else {
        return false;
    };
    let GpuLifecycleSlotV1::Active { runtime: rt, .. } = &mut *lifecycle else {
        // Dawn also paints on a software framebuffer before GPU handoff.
        return true;
    };
    if rt.render_path == GpuRenderPathV1::DawnBackdrop {
        return rt.desktop_admits_animation();
    }
    if rt.render_path != GpuRenderPathV1::Cpu2d {
        return true;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if repaint::needs_rebuild(rt) {
        drop(lifecycle);
        let _ = present_damage(&[]);
        return false;
    }
    match rt.controlq_state.observation() {
        GpuControlqObservationV1::Prepared(GpuControlqCompletionModeV1::Synchronous)
        | GpuControlqObservationV1::AvailPublished(GpuControlqCompletionModeV1::Synchronous)
        | GpuControlqObservationV1::NotifySubmitted(GpuControlqCompletionModeV1::Synchronous)
        | GpuControlqObservationV1::UsedObservedAwaitingTerminal(
            GpuControlqCompletionModeV1::Synchronous,
        ) => return false,
        _ => {}
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let previous = repaint_barrier::animation(rt);
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let previous = rt.observe_present_async_terminal_once();
    match previous {
        PresentAsyncStateV1::Idle | PresentAsyncStateV1::Completed => {}
        PresentAsyncStateV1::InFlight => return false,
        PresentAsyncStateV1::Invalidated(reason) => {
            // The timeout has just marked the GPU unhealthy. There might
            // never be another present. Keep the same exclusive lifecycle
            // through the attempt, without recursive lock acquisition.
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            if repaint_barrier::timeout(&rt.controlq_state) {
                let call = PRESENT_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
                let mut guard = GpuRuntimeGuardV1 { lifecycle };
                let _ = repaint::hardware(&mut guard, call);
                return false;
            }
            mark_unhealthy(reason.as_str());
            return false;
        }
    }
    if rt.present_async_pending.is_none() {
        return true;
    }
    // A coalesced rectangle still contains the previous frame. Publish it
    // before changing the shell, even when no other surface has new damage.
    drop(lifecycle);
    let _ = present_damage(&[]);
    false
}

fn scanout_damage(rects: &[ClipRect], width: u32, height: u32) -> Option<VirtioGpuRect> {
    rects
        .iter()
        .filter_map(|r| {
            let x = (r.x.max(0) as u32).min(width);
            let y = (r.y.max(0) as u32).min(height);
            let right = (r.x.saturating_add(r.w).max(0) as u32).min(width);
            let bottom = (r.y.saturating_add(r.h).max(0) as u32).min(height);
            (right > x && bottom > y).then(|| VirtioGpuRect {
                x,
                y,
                width: right - x,
                height: bottom - y,
            })
        })
        .reduce(union_rect)
}

impl GpuRuntime {
    // Pending regions, resource transfers and flushes stay in output
    // coordinates. Clip in desktop coordinates before scaling exactly once.
    fn output_damage(&self, rects: &[ClipRect]) -> Option<VirtioGpuRect> {
        let (w, h) = self.desktop_extent();
        let r = scanout_damage(rects, w, h)?;
        if !self.split_output() {
            return Some(r);
        }
        let n = virgl_composition::raster::SCALE;
        Some(VirtioGpuRect {
            x: r.x * n,
            y: r.y * n,
            width: r.width * n,
            height: r.height * n,
        })
    }
}

// Conservative policy for the CPU2d path: an extra synchronous round
// trip must save strictly more than 128 KiB. This is a cost parameter,
// not a claim that each device or host has the same break-even point.
const EXTRA_TRANSFER_CHARGE: u64 = 128 * 1024;
fn as_rect(b: patches::Bounds) -> VirtioGpuRect {
    VirtioGpuRect {
        x: b.lo[0],
        y: b.lo[1],
        width: b.hi[0] - b.lo[0],
        height: b.hi[1] - b.lo[1],
    }
}

fn separated_damage(
    rt: &mut GpuRuntime,
    rects: &[ClipRect],
    full: VirtioGpuRect,
) -> Option<[VirtioGpuRect; 2]> {
    let (width, height) = (rt.fb_w, rt.fb_h);
    // Same bound as the compositor. The hull remains valid at larger counts.
    const MAX: usize = 6;
    if !(2..=MAX).contains(&rects.len()) {
        return None;
    }
    let mut boxes = [patches::Bounds::EMPTY; MAX];
    let mut n = 0;
    for item in rects {
        if let Some(r) = scanout_damage(core::slice::from_ref(item), width, height) {
            boxes[n] = patches::Bounds {
                lo: [r.x, r.y],
                hi: [r.x + r.width, r.y + r.height],
            };
            n += 1;
        }
    }
    let pair = patches::cheaper(&boxes[..n], EXTRA_TRANSFER_CHARGE)?;
    // CPU2d uses the original pitch even if the visible mode is smaller.
    // Other layouts or a still-owned staging buffer require the old path.
    let (w, h, pitch) = rt.backing?.layout.dimensions();
    let staging = rt.fb_base_uva;
    let source = framebuffer::fb_base_uva()?;
    if rt.fb_bpp != 4
        || width > w
        || height > h
        || rt.fb_pitch != pitch
        || pitch % 4 != 0
        || !scanout_extent_fits(w, h, pitch, rt.fb_bytes)
        || !rt.staging_terminal_quiescent()
        || source == 0
        || staging == 0
        || source.abs_diff(staging) < rt.fb_bytes as usize
        || source.checked_add(rt.fb_bytes as usize).is_none()
        || staging.checked_add(rt.fb_bytes as usize).is_none()
    {
        return None;
    }
    let extent = patches::Bounds {
        lo: [full.x, full.y],
        hi: [full.x + full.width, full.y + full.height],
    };
    let same = patches::gap_intact(extent, pair, |y, x, end| {
        let offset = y as usize * pitch as usize + x as usize * 4;
        let n = (end - x) as usize * 4;
        // SAFETY: same two pinned buffers and exclusive presenter as the
        // staging copy. Both extents have been checked against the original
        // reservation. Only clipped, visible row fragments are read.
        unsafe {
            crate::scanline::bytes(
                slice::from_raw_parts((source + offset) as *const u8, n),
                slice::from_raw_parts((staging + offset) as *const u8, n),
            )
        }
    });
    same.then(|| pair.map(as_rect))
}

// Each leaf authenticates the normal single-rectangle coordinates, layout,
// frame id and exact DMA bytes. Do not hash an unwritten intervening gap.
fn patch_digest(
    rt: &GpuRuntime,
    pair: [VirtioGpuRect; 2],
    call: u64,
) -> Option<GuestFrameDigestPending> {
    let mut a = build_framebuffer_present_digest_pending(rt, Some(pair[0]), call)?;
    let b = build_framebuffer_present_digest_pending(rt, Some(pair[1]), call)?;
    let mut h = ioos::image_digest::Sha256Stream::new();
    h.update(b"kagiroi.displayos.guest_frame.framebuffer_patches.v1\0");
    h.update(&2u32.to_le_bytes());
    h.update(&a.digest);
    h.update(&b.digest);
    a.digest = h.finalize();
    a.damage_rect_count = 2;
    a.damage_bytes = a.damage_bytes.checked_add(b.damage_bytes)?;
    Some(a)
}

// A partially transferred image is never published as finished.
// Retain the entire uncovered region through any later failed retry.
fn missed_frame(rt: &mut GpuRuntime, damage: VirtioGpuRect, healthy: bool) {
    let known = match rt.controlq_state.observation() {
        GpuControlqObservationV1::Indeterminate(reason)
        | GpuControlqObservationV1::Invalidated(reason) => {
            mark_unhealthy(reason.as_str());
            false
        }
        GpuControlqObservationV1::Idle
        | GpuControlqObservationV1::Completed {
            completion_mode: GpuControlqCompletionModeV1::Synchronous,
            ..
        } => true,
        _ => {
            mark_unhealthy("partial_frame_unsettled");
            false
        }
    };
    rt.present_async_pending = patches::pending(PRESENT_ASYNC, known, damage);
    if healthy && PRESENT_FAILS.fetch_add(1, Ordering::Relaxed) >= 3 {
        mark_unhealthy("present_failed");
    }
}

pub fn present_damage(rects: &[ClipRect]) -> bool {
    let healthy = GPU_HEALTHY.load(Ordering::Acquire);
    let Some(mut guard) = try_lock_runtime("present") else {
        let fails = PRESENT_FAILS.fetch_add(1, Ordering::Relaxed) + 1;
        if fails >= 4 {
            mark_unhealthy("present_lock_busy");
        }
        return false;
    };
    let rt = &mut *guard;
    if rt.render_path == GpuRenderPathV1::DawnBackdrop
        && DAWN_DESKTOP_OWNER.load(Ordering::Acquire) == rt.lifecycle_generation
    {
        let region = rt.output_damage(rects);
        if region.is_none() && rt.dawn_pending_damage.is_none() {
            return true;
        }
        return match rt.present_dawn_desktop(region) {
            Ok(()) => true,
            Err(error) => {
                crate::serial_println!(
                    "[GUI][GPU] dawn desktop composition failed error={:?} fb={}x{}",
                    error,
                    rt.fb_w,
                    rt.fb_h
                );
                if let Some(session) = &mut rt.virgl_composition {
                    session.invalidate(error);
                }
                mark_unhealthy("dawn_desktop_composition_failed");
                false
            }
        };
    }
    if rt.composition_blocks_legacy() {
        return false;
    }
    if !rt.scanout_set {
        return false;
    }
    let call = PRESENT_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let rt = {
        if let Some(ok) = repaint::hardware(&mut guard, call) {
            return ok;
        }
        &mut *guard
    };
    let log = call <= 8 || call.is_multiple_of(256);

    let fb_w = rt.fb_w;
    let fb_h = rt.fb_h;
    if fb_w == 0 || fb_h == 0 {
        return false;
    }

    rt.stage_transfer_submit_ms = 0;
    rt.stage_transfer_resp_ms = 0;
    rt.stage_transfer_bytes = 0;
    rt.stage_flush_submit_ms = 0;
    rt.stage_flush_resp_ms = 0;
    rt.stage_flush_bytes = 0;

    let mut total_bytes: u64 = 0;
    let mut rects_sent: u32 = 0;
    let mut ok_all = true;
    let async_flush_mode = PRESENT_ASYNC;
    let spin_budget = if healthy {
        SUBMIT_SPIN_LIMIT
    } else {
        SUBMIT_SPIN_LIMIT_UNHEALTHY
    };

    if async_flush_mode {
        let state = rt.poll_present_async_completion();
        match state {
            PresentAsyncStateV1::Idle => {}
            PresentAsyncStateV1::Completed => {
                if !rt.retire_completed_async_present() {
                    return false;
                }
            }
            PresentAsyncStateV1::InFlight => {
                if let Some(r) = rt.output_damage(rects) {
                    rt.present_async_pending = Some(
                        rt.present_async_pending
                            .map_or(r, |prev| union_rect(prev, r)),
                    );
                }
                present_trace::coalesced();
                return true;
            }
            PresentAsyncStateV1::Invalidated(reason) => {
                #[cfg(all(target_arch = "aarch64", target_os = "none"))]
                if let Some(ok) = repaint::after_timeout(&mut guard, call) {
                    return ok;
                }
                mark_unhealthy(reason.as_str());
                crate::serial_println!(
                    "[GUI][GPU] present blocked blocking_reason={}",
                    reason.as_str()
                );
                return false;
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let rt = &mut *guard;
    // Coalesce pending and current CPU damage before the first staging write.
    // InFlight returned above, so neither staging bytes nor their digest can
    // change while the device still owns the previous transfer/flush.
    let pending = rt.present_async_pending.is_some();
    let mut flush_rect: Option<VirtioGpuRect> = if async_flush_mode {
        rt.present_async_pending
            .take()
            .map(|r| as_rect(patches::normalize(r.x, r.y, r.width, r.height, fb_w, fb_h)))
    } else {
        None
    };
    if let Some(region) = rt.output_damage(rects) {
        flush_rect = Some(flush_rect.map_or(region, |previous| union_rect(previous, region)));
    }
    let Some(damage) = flush_rect else {
        return true;
    };
    let Some(enough_for_pair) = patches::budget(rt.controlq_next_fence_id) else {
        mark_unhealthy("display_fence_exhausted");
        return false;
    };
    let mut trace = present_trace::Transfer::start();
    // Preserve deferred damage, legacy sync and the single-wait timing
    // diagnostic. Only split while our resource is already current and
    // all reported damage is from the present frame.
    let pair = if enough_for_pair
        && async_flush_mode
        && !pending
        && healthy
        && trace.is_none()
        && rt.render_path == GpuRenderPathV1::Cpu2d
        && rt.scanout_is_framebuffer()
    {
        separated_damage(rt, rects, damage)
    } else {
        None
    };
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let prior = (rt.controlq_last_owned_fence_id, rt.driver_avail_idx);
    if let Some(parts) = pair {
        let ready = patches::prepare(parts, |step, part| match step {
            patches::Step::Stage => rt.copy_framebuffer_damage_to_staging(part),
            patches::Step::Transfer => rt.cmd_transfer_to_host_rect_with_budget(part, spin_budget),
        });
        if !ready {
            missed_frame(rt, damage, healthy);
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            if let Some(ok) = repaint::after_timeout(&mut guard, call) {
                return ok;
            }
            return false;
        }
    } else {
        if !rt.copy_framebuffer_damage_to_staging(damage) {
            missed_frame(rt, damage, healthy);
            return false;
        }
        if let Some(t) = &mut trace {
            t.staged();
        }
        ok_all = rt.cmd_transfer_to_host_rect_with_budget(damage, spin_budget);
        if let Some(t) = &mut trace {
            t.transferred();
        }
    }
    // Existing coverage stats describe the FLUSH. stage_transfer_bytes
    // counts payloads submitted to TRANSFER_TO_HOST_2D separately.
    total_bytes = u64::from(damage.width) * u64::from(damage.height) * 4;
    rects_sent = 1;
    let presented_rect = flush_rect;
    if ok_all {
        if let Some(fr) = flush_rect {
            if async_flush_mode {
                let flush_bytes = (fr.width as u64)
                    .saturating_mul(fr.height as u64)
                    .saturating_mul(4);
                let digest_start = trace.as_ref().map(|_| ui_runtime::rdtsc());
                let frame = if let Some(parts) = pair {
                    let Some(digest) = patch_digest(rt, parts, call as u64) else {
                        missed_frame(rt, fr, healthy);
                        return false;
                    };
                    Some(digest)
                } else {
                    build_framebuffer_present_digest_pending(rt, presented_rect, call as u64)
                };
                let async_frame_digest = frame.map(|frame| AsyncPresentFrameDigestPendingV1 {
                    present_count: call as u64,
                    frame,
                });
                if let (Some(t), Some(start), Some(pending)) =
                    (&mut trace, digest_start, &async_frame_digest)
                {
                    t.hashed(start, pending.frame.damage_bytes);
                }
                let ok_submit = rt.cmd_resource_flush_async(rt.resource_id, fr, async_frame_digest);
                if !ok_submit {
                    match rt.controlq_state.observation() {
                        GpuControlqObservationV1::Indeterminate(reason)
                        | GpuControlqObservationV1::Invalidated(reason) => {
                            rt.present_async_pending = None;
                            mark_unhealthy(reason.as_str());
                            return false;
                        }
                        _ => {
                            // Only a pre-publication busy outcome may be
                            // coalesced. Published/unknown outcomes above are
                            // terminal and never retried.
                            rt.present_async_pending = Some(fr);
                            if let Some(t) = trace {
                                t.finish(present_trace::Path::FlushBusy);
                            }
                            return true;
                        }
                    }
                }
                total_bytes = flush_bytes;
                rects_sent = 1;
            } else if !rt.cmd_resource_flush_with_budget(rt.resource_id, fr, spin_budget) {
                ok_all = false;
            }
        }
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let rt = {
        if !ok_all && let Some(ok) = repaint::after_timeout(&mut guard, call) {
            return ok;
        }
        &mut *guard
    };
    if ok_all && let Some(t) = trace {
        t.finish(if async_flush_mode {
            present_trace::Path::Async
        } else {
            present_trace::Path::Sync
        });
    }
    let stage_total_ms = rt
        .stage_transfer_submit_ms
        .saturating_add(rt.stage_transfer_resp_ms)
        .saturating_add(rt.stage_flush_submit_ms)
        .saturating_add(rt.stage_flush_resp_ms);
    if log || stage_total_ms >= GPU_STAGE_STALL_MS.saturating_mul(4) {
        crate::serial_println!(
            "[GUI][GPU] present_stage transfer_ms={}+{} flush_ms={}+{} bytes_t={} bytes_f={} rects={}",
            rt.stage_transfer_submit_ms,
            rt.stage_transfer_resp_ms,
            rt.stage_flush_submit_ms,
            rt.stage_flush_resp_ms,
            rt.stage_transfer_bytes,
            rt.stage_flush_bytes,
            rects_sent
        );
    }
    PRESENT_BYTES_ACCUM.fetch_add(total_bytes, Ordering::Relaxed);
    PRESENT_RECTS_ACCUM.fetch_add(rects_sent as u64, Ordering::Relaxed);
    PRESENT_CALLS_ACCUM.fetch_add(1, Ordering::Relaxed);
    if ok_all {
        PRESENT_FAILS.store(0, Ordering::Relaxed);
        if !healthy {
            GPU_HEALTHY.store(true, Ordering::Release);
            crate::serial_println!("[GUI][GPU] recovered by present");
        }
        if !async_flush_mode {
            completed_cpu_frame(rt, presented_rect, call);
        }
    } else {
        missed_frame(rt, damage, healthy);
    }
    if log || !ok_all {
        crate::serial_println!(
            "[GUI][GPU] present summary rects={} bytes={} ok={}",
            rects_sent,
            total_bytes,
            ok_all as u8
        );
    }
    ok_all
}

fn completed_cpu_frame(rt: &GpuRuntime, presented_rect: Option<VirtioGpuRect>, call: u32) {
    COMPLETED_SCANOUT_FLUSHES.fetch_add(1, Ordering::Release);
    let framebuffer_digest =
        build_framebuffer_present_digest_pending(rt, presented_rect, call as u64);
    emit_guest_frame_digest_after_present(call as u64, framebuffer_digest);
}

pub fn upload_surface_damage(
    win_id: u16,
    ptr: *const u32,
    stride_px: usize,
    w: usize,
    h: usize,
    rects: &[ClipRect],
) -> bool {
    upload_surface_damage_fail_closed(win_id, ptr, stride_px, w, h, rects)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceZeroCopyAttachBlockerV1 {
    MappingLeaseReceiptRequired,
}

impl SurfaceZeroCopyAttachBlockerV1 {
    const fn blocking_reason(self) -> &'static str {
        match self {
            Self::MappingLeaseReceiptRequired => "surface_pool_mapping_lease_receipt_required",
        }
    }
}

fn require_surface_zero_copy_attach_receipt() -> Result<(), SurfaceZeroCopyAttachBlockerV1> {
    // A caller-owned pointer is not DMA authority. SurfacePool must provide an
    // exact MappingLease/PageBackingReceipt before zero-copy attach can return.
    Err(SurfaceZeroCopyAttachBlockerV1::MappingLeaseReceiptRequired)
}

fn upload_surface_damage_fail_closed(
    _win_id: u16,
    ptr: *const u32,
    stride_px: usize,
    w: usize,
    h: usize,
    _rects: &[ClipRect],
) -> bool {
    if ptr.is_null() || stride_px == 0 || w == 0 || h == 0 {
        return false;
    }
    let blocker = match require_surface_zero_copy_attach_receipt() {
        Err(blocker) => blocker,
        Ok(()) => return false,
    };
    let log = SURFACE_ZERO_COPY_BLOCK_LOGS.fetch_add(1, Ordering::Relaxed);
    if log < 4 || log.is_power_of_two() {
        crate::serial_println!(
            "[GUI][GPU] surface_zero_copy status=blocked blocking_reason={}",
            blocker.blocking_reason()
        );
    }
    // false retains the independently capability-bound framebuffer
    // copy/composite present path selected by the compositor.
    false
}

// --- Helpers -----------------------------------------------------------------
fn emit_guest_frame_digest_after_present(
    present_count: u64,
    pending: Option<GuestFrameDigestPending>,
) {
    let Some(pending) = pending else {
        return;
    };
    emit_guest_frame_digest_event(present_count, pending);
}

fn emit_guest_frame_digest_event(present_count: u64, pending: GuestFrameDigestPending) {
    crate::trace::klog2::emit_display_frame_digest(crate::trace::klog2::DisplayFrameDigestEvent {
        run_id: pending.frame_id,
        frame_id: pending.frame_id,
        surface_id: pending.win_id as u64,
        width: pending.width,
        height: pending.height,
        stride_bytes: pending.stride_bytes,
        damage_rect_count: pending.damage_rect_count,
        damage_bytes: pending.damage_bytes,
        present_count,
        source: pending.source,
        flags: GUEST_FRAME_DIGEST_FLAG_PRESENTED,
        frame_digest: pending.digest,
    });
}

fn build_framebuffer_present_digest_pending(
    rt: &GpuRuntime,
    rect: Option<VirtioGpuRect>,
    frame_id: u64,
) -> Option<GuestFrameDigestPending> {
    // A CPU framebuffer hash is evidence only for the framebuffer path. It
    // must never be relabelled as a Vulkan swapchain/renderpass receipt.
    if !rt.scanout_is_framebuffer() {
        return None;
    }
    if rt.fb_w == 0 || rt.fb_h == 0 || rt.fb_bpp != 4 {
        return None;
    }
    let base = rt.fb_base_uva as *const u8;
    if base.is_null() {
        return None;
    }
    let stride_bytes = if rt.fb_pitch == 0 {
        rt.fb_w.saturating_mul(rt.fb_bpp.max(1))
    } else {
        rt.fb_pitch
    };
    if stride_bytes == 0 {
        return None;
    }
    let rect = rect?;
    let x0 = rect.x.min(rt.fb_w);
    let y0 = rect.y.min(rt.fb_h);
    let x1 = rect.x.saturating_add(rect.width).min(rt.fb_w);
    let y1 = rect.y.saturating_add(rect.height).min(rt.fb_h);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let width = x1 - x0;
    let height = y1 - y0;
    let row_bytes = width.saturating_mul(rt.fb_bpp) as usize;
    if row_bytes == 0 {
        return None;
    }

    let mut hasher = ioos::image_digest::Sha256Stream::new();
    hasher.update(b"kagiroi.displayos.guest_frame.framebuffer_present_damage.v1\0");
    hasher.update(&frame_id.to_le_bytes());
    hasher.update(&rt.fb_w.to_le_bytes());
    hasher.update(&rt.fb_h.to_le_bytes());
    hasher.update(&stride_bytes.to_le_bytes());
    hasher.update(&x0.to_le_bytes());
    hasher.update(&y0.to_le_bytes());
    hasher.update(&width.to_le_bytes());
    hasher.update(&height.to_le_bytes());

    let mut damage_bytes = 0u64;
    let fb_bytes = rt.fb_bytes as usize;
    for y in y0..y1 {
        let offset = (y as usize)
            .saturating_mul(stride_bytes as usize)
            .saturating_add((x0 as usize).saturating_mul(rt.fb_bpp as usize));
        let end = offset.saturating_add(row_bytes);
        if end > fb_bytes {
            return None;
        }
        let row = unsafe { slice::from_raw_parts(base.add(offset), row_bytes) };
        hasher.update(row);
        damage_bytes = damage_bytes.saturating_add(row_bytes as u64);
    }
    if damage_bytes == 0 {
        return None;
    }
    let digest = hasher.finalize();
    Some(GuestFrameDigestPending {
        win_id: 0,
        frame_id,
        width: rt.fb_w,
        height: rt.fb_h,
        stride_bytes,
        damage_rect_count: 1,
        damage_bytes,
        source: GUEST_FRAME_DIGEST_SOURCE_FRAMEBUFFER_PRESENT_DAMAGE,
        digest,
    })
}

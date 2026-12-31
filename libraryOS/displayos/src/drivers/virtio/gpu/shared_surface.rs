#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SharedCursor {
    pub owner: u32,
    generation: u64,
    source: Option<abi::klog2::DawnSurfaceCommit>,
    pub hotspot: [i32; 2],
    pub tile: [u32; 2],
    pub size: [u32; 2],
    pub opaque: bool,
}
static CURSOR_REFERENCE_REQUESTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
pub(crate) fn cursor_needs_reference() -> bool {
    CURSOR_REFERENCE_REQUESTED.load(Ordering::Acquire)
}
static PRESENTED_CURSOR: spin::Mutex<Option<abi::klog2::DawnSurfaceCommit>> =
    spin::Mutex::new(None);
pub(crate) fn cursor_presented(client: u32, surface: u32, commit: u32) -> bool {
    PRESENTED_CURSOR.lock().is_some_and(|c| {
        c.client == client && c.surface == surface && c.commit >= u64::from(commit)
    })
}
static CLIENT_CURSOR: spin::Mutex<Option<SharedCursor>> = spin::Mutex::new(None);
pub(crate) fn client_cursor() -> Option<SharedCursor> {
    CLIENT_CURSOR.lock().filter(|cursor| {
        GPU_HEALTHY.load(Ordering::Acquire)
            && cursor.generation == DAWN_READY_OWNER.load(Ordering::Acquire)
    })
}
pub(crate) fn restore_cursor(owner: u32) {
    let mut cursor = CLIENT_CURSOR.lock();
    if cursor.is_some_and(|c| c.owner == owner) {
        *cursor = None;
        drop(cursor);
        *PRESENTED_CURSOR.lock() = None;
        crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty(
            "cursor-leave",
        ));
    }
}
pub(crate) fn hide_client_cursor(owner: u32) {
    *PRESENTED_CURSOR.lock() = None;
    *CLIENT_CURSOR.lock() = Some(SharedCursor {
        owner,
        generation: DAWN_READY_OWNER.load(Ordering::Acquire),
        source: None,
        hotspot: [0; 2],
        tile: [0; 2],
        size: [0; 2],
        opaque: false,
    });
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("cursor-hidden"));
}
pub(crate) enum CursorImport {
    Ready,
    Retry,
    Unavailable,
}
pub(crate) fn import_client_cursor(
    key: abi::klog2::DawnSurfaceCommit,
    hotspot: [i32; 2],
    size: [u32; 2],
    opaque: bool,
    address: usize,
    stride: u32,
    reuse: bool,
) -> CursorImport {
    let owner = key.client;
    let [w, h] = size;
    if w == 0 || h == 0 || w > 64 || h > 64 {
        return CursorImport::Unavailable;
    }
    let Some(mut rt) = try_lock_runtime("shared_cursor") else {
        return CursorImport::Retry;
    };
    if !GPU_HEALTHY.load(Ordering::Acquire)
        || rt.dawn_flight.is_some()
        || rt.lifecycle_generation != DAWN_READY_OWNER.load(Ordering::Acquire)
    {
        return CursorImport::Retry;
    }
    let Some(session) = rt.virgl_composition.as_ref() else {
        return CursorImport::Retry;
    };
    if session.pipeline.phase() != virgl_composition::Phase::Ready
        || session.pipeline.pending().is_some()
    {
        return CursorImport::Retry;
    }
    let Some(g) = session.pipeline.atlas_geometry() else {
        return CursorImport::Retry;
    };
    if g.height < rt.fb_h.saturating_add(64) || g.width < w {
        return CursorImport::Unavailable;
    }
    let tile = [0, g.height - 64];
    let input = SharedSurfaceUpload {
        key,
        source: address,
        stride,
        dst: TextureRegion {
            x: tile[0],
            y: tile[1],
            width: w,
            height: h,
        },
        slot: MAX_WINDOW_QUADS,
    };
    if !reuse && !rt.upload_shared_surface(&input) {
        return CursorImport::Unavailable;
    }
    if (cursor_needs_reference()
        || cfg!(any(
            feature = "dawn-virgl-motion",
            feature = "dawn-virgl-shared"
        )))
        && !rt.capture_shared_reference(&input)
    {
        return CursorImport::Unavailable;
    }
    CURSOR_REFERENCE_REQUESTED.store(false, Ordering::Release);
    *PRESENTED_CURSOR.lock() = None;
    *CLIENT_CURSOR.lock() = Some(SharedCursor {
        owner,
        generation: rt.lifecycle_generation,
        source: Some(key),
        hotspot,
        tile,
        size,
        opaque,
    });
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("cursor-import"));
    CursorImport::Ready
}

/// The source borrow is consumed synchronously while the compositor holds
/// the window. The kernel, independently, retains each shared object until
/// the exact IOMMU UNMAP acknowledges retirement.
#[derive(Clone, Copy)]
pub(crate) struct SharedSurfaceUpload {
    pub key: abi::klog2::DawnSurfaceCommit,
    pub source: usize,
    pub stride: u32,
    pub dst: TextureRegion,
    pub slot: usize,
}
// One shared import needs ATTACH, TRANSFER and DETACH before the borrow
// can end. Hundreds of synchronous commands can block an entire opening
// animation. Ordinary large clients already have a retained atlas tile.
// Shared diagnostics and client cursors still exercise the loan protocol.
const SHARED_ROW_BUDGET: usize = (virgl_composition::SHARED_SEGMENTS - 1) * 4096;

fn use_shared_upload(slot: usize, stride: u32, height: u32, verify: bool) -> bool {
    verify
        || slot == MAX_WINDOW_QUADS
        || stride
            .checked_mul(height)
            .is_some_and(|n| n as usize <= SHARED_ROW_BUDGET)
}

fn note_shared_import(key: abi::klog2::DawnSurfaceCommit, step: u32, detail: u32) {
    if cfg!(feature = "dawn-virgl-shared") {
        static SEEN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let bit = 1u32 << (step + if key.window_generation == 0 { 16 } else { 0 });
        if SEEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
            crate::trace::klog2::emit_app_effect_observed(
                key.session,
                0x4453_0000 | step,
                detail,
                key.surface,
                key.buffer,
            );
        }
    }
}
impl GpuRuntime {
    fn shared_custody(&mut self) -> Option<&mut GpuDmaManagerCustodyV1> {
        self.lifecycle_custody.as_mut()?.backing_dma.as_mut()
    }
    fn upload_shared_surface(&mut self, input: &SharedSurfaceUpload) -> bool {
        note_shared_import(input.key, 0, input.slot as u32);
        let Some(grant) = self
            .lifecycle_custody
            .as_ref()
            .and_then(|c| c.graphics_binding)
        else {
            return false;
        };
        if grant.purpose != abi::iommu_bootinfo::PURPOSE_DISPLAY
            || !grant.canonical()
            || input.slot > MAX_WINDOW_QUADS
            || input.dst.width == 0
            || input.dst.height == 0
            || input.source == 0
            || input
                .dst
                .width
                .checked_mul(4)
                .is_none_or(|w| w > input.stride)
            || input.stride % 4 != 0
            || input.stride.checked_mul(input.dst.height).is_none()
        {
            return false;
        }
        // Even worst-case physically fragmented rows fit the bounded attach
        // packet. Each stripe is detached and unmapped before the next one.
        if !use_shared_upload(
            input.slot,
            input.stride,
            input.dst.height,
            cfg!(any(
                feature = "dawn-virgl-shared",
                feature = "dawn-virgl-motion"
            )),
        ) {
            return false;
        }
        let budget = SHARED_ROW_BUDGET;
        if input.dst.width as usize * 4 > budget {
            return false;
        }
        let lines = (budget / input.stride as usize).max(1) as u32;
        let mut proof = abi::klog2::DawnSharedPageScanout {
            generation: self.lifecycle_generation,
            session: input.key.session,
            client: input.key.client,
            surface: input.key.surface,
            buffer: input.key.buffer,
            commit: input.key.commit,
            kind: if input.slot == MAX_WINDOW_QUADS { 2 } else { 1 },
            domain: grant.hardware_domain,
            width: input.dst.width,
            height: input.dst.height,
            ..Default::default()
        };
        let mut y = 0;
        while y < input.dst.height {
            let h = lines.min(input.dst.height - y);
            let n = (h - 1) as usize * input.stride as usize + input.dst.width as usize * 4;
            let Some(base) = input.source.checked_add(y as usize * input.stride as usize) else {
                return false;
            };
            if base.checked_add(n).is_none() {
                return false;
            }
            let Some(custody) = self.shared_custody() else {
                return false;
            };
            if !custody.shared_reads.is_empty()
                || custody
                    .shared_reads
                    .try_reserve(virgl_composition::SHARED_SEGMENTS)
                    .is_err()
            {
                return false;
            }
            let mut segments = [(0, 0); virgl_composition::SHARED_SEGMENTS];
            let mut count = 0;
            let mut used = 0;
            while used < n && count < segments.len() {
                let lease = match libos_common::dma::SharedDmaReadLease::lend(
                    grant.binding,
                    base + used,
                    n - used,
                ) {
                    Ok(loan) => loan,
                    Err(error) => {
                        note_shared_import(input.key, 1, error as u32);
                        break;
                    }
                };
                let bytes = lease.bytes() as u32;
                if proof.first_mapping == 0 {
                    proof.first_mapping = lease.mapping_generation();
                }
                proof.segments += 1;
                proof.bytes += u64::from(bytes);
                let addr = lease.iova();
                custody.shared_reads.push(lease);
                segments[count] = (addr, bytes);
                count += 1;
                used += bytes as usize;
            }
            if used != n {
                if !custody.close_shared_reads() {
                    GPU_HEALTHY.store(false, Ordering::Release);
                }
                return false;
            }
            let u = virgl_composition::SharedUpload {
                dst: TextureRegion {
                    y: input.dst.y + y,
                    height: h,
                    ..input.dst
                },
                stride: input.stride,
                segments,
                count,
            };
            if self
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .start_shared_upload(u)
                .is_err()
            {
                note_shared_import(input.key, 2, 0);
                if !self.shared_custody().unwrap().close_shared_reads() {
                    GPU_HEALTHY.store(false, Ordering::Release);
                }
                return false;
            }
            while self.virgl_composition.as_ref().unwrap().pipeline.phase()
                != virgl_composition::Phase::Ready
            {
                let phase = self.virgl_composition.as_ref().unwrap().pipeline.phase();
                if let Err(error) = self.run_composition_command() {
                    if let virgl_composition::Phase::SharedUpload(step) = phase {
                        note_shared_import(
                            input.key,
                            3 + u32::from(step),
                            match error {
                                virgl_composition::Error::Device(code) => code,
                                _ => 0,
                            },
                        );
                    }
                    // Keep the loans in reset custody if ATTACH, transfer or
                    // DETACH may already have reached the host.
                    GPU_HEALTHY.store(false, Ordering::Release);
                    return false;
                }
                let done = self
                    .virgl_composition
                    .as_ref()
                    .unwrap()
                    .last_terminal
                    .unwrap()
                    .queue
                    .fence_id;
                match phase {
                    virgl_composition::Phase::SharedUpload(3) if proof.attach == 0 => {
                        proof.attach = done
                    }
                    virgl_composition::Phase::SharedUpload(4) => proof.transfer = done,
                    virgl_composition::Phase::SharedUpload(5) => proof.detach = done,
                    _ => {}
                }
            }
            let session = self.virgl_composition.as_mut().unwrap();
            session.shared_detached = session.last_terminal.map(|t| t.queue.fence_id);
            if !self.shared_custody().unwrap().close_shared_reads() {
                note_shared_import(input.key, 10, 0);
                GPU_HEALTHY.store(false, Ordering::Release);
                return false;
            }
            y += h;
        }
        let session = self.virgl_composition.as_mut().unwrap();
        session.reference_keys[input.slot] = None;
        session.shared_witnesses[input.slot] = Some(proof);
        note_shared_import(input.key, 11, proof.segments);
        true
    }

    fn capture_shared_reference(&mut self, input: &SharedSurfaceUpload) -> bool {
        let session = self.virgl_composition.as_mut().unwrap();
        if session.reference_keys[input.slot] == Some((input.key, input.dst)) {
            return true;
        }
        {
            // Independent CPU oracle only. These bytes never enter the guest
            // atlas or a transfer to the device.
            let mut raw = alloc::vec::Vec::new();
            if raw
                .try_reserve_exact(input.dst.width as usize * input.dst.height as usize)
                .is_err()
            {
                return false;
            }
            for row in 0..input.dst.height as usize {
                let ptr = (input.source + row * input.stride as usize) as *const u32;
                for x in 0..input.dst.width as usize {
                    raw.push(unsafe { ptr.add(x).read_volatile() });
                }
            }
            session.shared_reference[input.slot] = raw;
            session.reference_keys[input.slot] = Some((input.key, input.dst));
        }
        true
    }
}

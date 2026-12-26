/// Facts from the existing controlq owner, with no acceptance/release grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirglClearReceiptV1 {
    pub lifecycle_generation: u64,
    pub context_id: u32,
    pub resource_id: u32,
    pub clear_fence: u64,
    pub clear_used_idx: u16,
    pub readback_fence: u64,
    pub readback_used_idx: u16,
    pub pixel_bgra_digest: [u8; 32],
}

pub fn virgl_clear_receipt() -> Option<VirglClearReceiptV1> {
    let slot = GPU_LIFECYCLE.lock();
    match &*slot {
        GpuLifecycleSlotV1::Active { runtime, .. }
            if runtime.render_path == GpuRenderPathV1::VirglClearRequired =>
        {
            runtime.virgl_clear_receipt
        }
        _ => None,
    }
}

/// The product base layer retains an immutable texture for one redraw.
pub struct DawnBackdrop {
    pub pixels: alloc::vec::Vec<u8>,
    pub generation: u64,
    pub blit_fence: u64,
    pub readback_fence: u64,
    pub digest: [u8; 32],
}

impl DawnBackdrop {
    pub const SIDE: usize = virgl::DAWN_SIDE;
}

pub fn dawn_backdrop() -> Option<alloc::sync::Arc<DawnBackdrop>> {
    let guard = GPU_LIFECYCLE.lock();
    if let GpuLifecycleSlotV1::Active { runtime, .. } = &*guard {
        return runtime.dawn_backdrop.clone();
    }
    None
}

impl GpuRuntime {
    fn begin_virgl_command(&mut self) -> Result<virgl::Command, virgl::Error> {
        if self.composition_blocks_legacy()
            || !self.wait_present_async_completion(SUBMIT_TIME_BUDGET_MS)
        {
            return Err(virgl::Error::QueueUnavailable);
        }
        let fence = self
            .next_controlq_fence_id()
            .ok_or(virgl::Error::WrongFence)?;
        let session = self.virgl_clear.as_mut().ok_or(virgl::Error::WrongOrder)?;
        let command = session.begin(fence)?;
        let mut bytes = [0u8; 128];
        bytes[..command.bytes().len()].copy_from_slice(command.bytes());
        if command.lifecycle_generation != self.lifecycle_generation
            || !self.prepare_controlq_buffers(bytes, command.response_bytes)
            || !self.begin_controlq_submission_with_fence(
                command.bytes().len() as u32,
                command.response_bytes as u32,
                GpuControlqCompletionModeV1::Synchronous,
                None,
                Some(command.fence_id),
            )
        {
            self.virgl_clear
                .as_mut()
                .unwrap()
                .invalidate(virgl::Error::QueueUnavailable);
            return Err(virgl::Error::QueueUnavailable);
        }
        Ok(command)
    }

    fn complete_virgl_command(
        &mut self,
        command: virgl::Command,
    ) -> Result<(virgl::Phase, u16), virgl::Error> {
        let GpuControlqStateV1::Completed { transaction, .. } = &self.controlq_state else {
            return Err(virgl::Error::QueueUnavailable);
        };
        let receipt = transaction
            .used_receipt
            .as_ref()
            .ok_or(virgl::Error::QueueUnavailable)?;
        if transaction.notify_receipt.is_none()
            || receipt.lifecycle_generation != command.lifecycle_generation
            || receipt.fence_id != command.fence_id
            || receipt.head_id != 0
            || receipt.used_idx != transaction.submission.expected_used_idx
            || transaction.submission.fence_id != command.fence_id
        {
            return Err(virgl::Error::QueueUnavailable);
        }
        let len = receipt.len as usize;
        if len > 24 + virgl::CAPSET_BYTES || len < 24 {
            return Err(virgl::Error::MalformedResponse);
        }
        let mut response = [0u8; 24 + virgl::CAPSET_BYTES];
        fence(Ordering::Acquire);
        for (i, byte) in response[..len].iter_mut().enumerate() {
            *byte = unsafe { ptr::read_volatile(self.resp_uva.add(i)) };
        }
        let used_idx = receipt.used_idx;
        let session = self.virgl_clear.as_mut().ok_or(virgl::Error::WrongOrder)?;
        let completed_phase = session.phase();
        session.complete(self.lifecycle_generation, &response[..len])?;
        if completed_phase == virgl::Phase::Capset {
            self.virgl_caps_v1 = Some(
                response[24..len]
                    .try_into()
                    .map_err(|_| virgl::Error::MalformedResponse)?,
            );
        }
        Ok((completed_phase, used_idx))
    }

    fn run_virgl_clear_readback(&mut self) -> bool {
        let dawn = self.render_path == GpuRenderPathV1::DawnBackdrop;
        let len = if dawn {
            virgl::DAWN_BYTES
        } else {
            virgl::PIXEL_BYTES
        };
        if self.composition_blocks_legacy()
            || self.render_path == GpuRenderPathV1::Cpu2d
            || self.virgl_clear.is_some()
            || self.fb_bytes < len as u32
            || self.fb_base_uva == 0
            || self.fb_base_uva.checked_add(len).is_none()
        {
            return false;
        }
        let context = 1;
        let resource = 2; // scanout1 is created only after this probe retires
        let new_session = if dawn {
            virgl::ClearReadback::new_dawn
        } else {
            virgl::ClearReadback::new
        };
        let Ok(session) = new_session(
            self.negotiated_features,
            self.lifecycle_generation,
            context,
            resource,
            self.fb_base_phys,
            self.fb_bytes as usize,
        ) else {
            return false;
        };
        self.virgl_clear = Some(session);
        let mut clear_used = None;
        let mut readback_used = None;
        let mut pixel_digest = None;
        let mut clear_pixels = [0u8; virgl::PIXEL_BYTES];
        let mut backdrop = alloc::vec::Vec::new();
        if dawn {
            if backdrop.try_reserve_exact(len).is_err() {
                return false;
            }
            backdrop.resize(len, 0);
        }
        let pixels: &mut [u8] = if dawn {
            &mut backdrop
        } else {
            &mut clear_pixels
        };
        // Each pass has one bounded command sequence and one pixel inspection.
        for _ in 0..if dawn { 18 } else { 13 } {
            match self.virgl_clear.as_ref().unwrap().phase() {
                virgl::Phase::VerifyPixels => {
                    fence(Ordering::Acquire);
                    for (i, pixel) in pixels.iter_mut().enumerate() {
                        *pixel =
                            unsafe { ptr::read_volatile((self.fb_base_uva as *const u8).add(i)) };
                    }
                    if self
                        .virgl_clear
                        .as_mut()
                        .unwrap()
                        .verify_pixels(self.lifecycle_generation, pixels)
                        .is_err()
                    {
                        return false;
                    }
                    pixel_digest = Some(Sha256::digest(&*pixels).into());
                }
                virgl::Phase::Closed => break,
                virgl::Phase::Unknown => return false,
                _ => {
                    let Ok(command) = self.begin_virgl_command() else {
                        return false;
                    };
                    if !self.finish_synchronous_controlq(SUBMIT_SPIN_LIMIT, SUBMIT_TIME_BUDGET_MS) {
                        self.virgl_clear
                            .as_mut()
                            .unwrap()
                            .invalidate(virgl::Error::QueueUnavailable);
                        return false;
                    }
                    match self.complete_virgl_command(command) {
                        Ok((virgl::Phase::Clear | virgl::Phase::Blit, used)) => {
                            clear_used = Some(used)
                        }
                        Ok((virgl::Phase::Readback, used)) => readback_used = Some(used),
                        Ok(_) => {}
                        Err(error) => {
                            self.virgl_clear.as_mut().unwrap().invalidate(error);
                            return false;
                        }
                    }
                }
            }
        }
        let Some((clear_fence, readback_fence)) =
            self.virgl_clear.as_ref().unwrap().completed_fences()
        else {
            return false;
        };
        let (Some(clear_used_idx), Some(readback_used_idx), Some(pixel_bgra_digest)) =
            (clear_used, readback_used, pixel_digest)
        else {
            return false;
        };
        if dawn {
            self.dawn_backdrop = Some(alloc::sync::Arc::new(DawnBackdrop {
                pixels: backdrop,
                generation: self.lifecycle_generation,
                blit_fence: clear_fence,
                readback_fence,
                digest: pixel_bgra_digest,
            }));
            return true;
        }
        self.virgl_clear_receipt = Some(VirglClearReceiptV1 {
            lifecycle_generation: self.lifecycle_generation,
            context_id: context,
            resource_id: resource,
            clear_fence,
            clear_used_idx,
            readback_fence,
            readback_used_idx,
            pixel_bgra_digest,
        });
        true
    }
}

// Scope activation to the same GPU owner even after a device restart.
static DAWN_DESKTOP_OWNER: AtomicU64 = AtomicU64::new(0);
static DAWN_APPEARANCE: spin::Mutex<(Option<[[u8; 3]; 3]>, bool)> = spin::Mutex::new((None, false));
static LAST_DESKTOP_PRESENT_MS: AtomicU64 = AtomicU64::new(0);

static DAWN_READY_OWNER: AtomicU64 = AtomicU64::new(0);
static SCENE_WORK: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Copy)]
struct CompletedDawnFrame {
    work: abi::klog2::KlogDawnFrameSubmissionV1,
}

impl CompletedDawnFrame {
    fn valid(self, owner: u64, ready: u64) -> bool {
        let f = self.work;
        owner != 0
            && owner == ready
            && f.generation == owner
            && f.ordinal != 0
            && f.fence != 0
            && f.counter_hz != 0
            && f.first_submit != 0
            && f.completed >= f.first_submit
    }
}

// The flight diagnostic reads these facts on its own stopped DisplayOS
// page. No screen content or authority is exposed to a client. Publish
// the material from the admitted draw only once its flush has returned.
#[derive(Clone, Copy)]
struct SkyProjection {
    lens: [u32; 4],
    actors: [u32; 3],
}

impl SkyProjection {
    fn selected(
        projection: Option<(u8, [u32; 3])>,
        draw: Option<virgl_composition::GrainDraw>,
    ) -> Option<Self> {
        let (4, actors) = projection? else {
            return None;
        };
        let d = draw?;
        let lens: [u32; 4] = d.uniforms[16..20].try_into().ok()?;
        (d.count > 0 && lens[2] != 0).then_some(Self { lens, actors })
    }
}

#[repr(C, align(512))]
struct SkyReceipt([u64; 16]);

impl SkyReceipt {
    fn set(
        &mut self,
        f: CompletedDawnFrame,
        owner: u64,
        ready: u64,
        selected: Option<SkyProjection>,
    ) {
        self.0.fill(0);
        let Some(sky) = selected.filter(|_| f.valid(owner, ready)) else {
            return;
        };
        let frame = f.work;
        let mut row = [0; 16];
        row[1..8].copy_from_slice(&[
            frame.generation,
            frame.ordinal,
            frame.fence,
            frame.first_submit,
            frame.completed,
            frame.counter_hz,
            4,
        ]);
        row[8..12].copy_from_slice(&sky.lens.map(u64::from));
        row[12..15].copy_from_slice(&sky.actors.map(u64::from));
        row[0] = u64::from_le_bytes(*b"KGCLOUD1");
        row[15] = row[..15].iter().fold(0u64, |v, x| v.rotate_left(7) ^ x);
        self.0 = row;
    }
}

impl SkyReceipt {
    fn scanout(
        &mut self,
        sky: &Self,
        boot: (u32, u32),
        output: (u32, u32),
        (scene, viewport): ([u32; 2], [u32; 5]),
    ) {
        self.0.fill(0);
        if sky.0[0] != u64::from_le_bytes(*b"KGCLOUD1") {
            return;
        }
        let pack = |(w, h): (u32, u32)| u64::from(w) | (u64::from(h) << 32);
        let mut row = [0u64; 16];
        row[0] = u64::from_le_bytes(*b"KGUHD001");
        row[1..7].copy_from_slice(&sky.0[1..7]);
        row[7..10].copy_from_slice(&[pack(boot), pack(output), pack((scene[0], scene[1]))]);
        row[10..15].copy_from_slice(&viewport.map(u64::from));
        row[15] = row[..15].iter().fold(0u64, |v, x| v.rotate_left(7) ^ x);
        self.0 = row;
    }
}
#[cfg(any(test, feature = "dawn-virgl-city-first"))]
const FIRST_FLIGHT_BYTES: usize = 28 * 1024 * 1024;
#[cfg(feature = "dawn-virgl-city-first")]
static FIRST_FLIGHT_RESERVATION: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "dawn-virgl-city-first")]
static FIRST_FLIGHT_RECEIPT: spin::Mutex<SkyReceipt> = spin::Mutex::new(SkyReceipt([0; 16]));

/// The paired experiment cannot grow its page set after the first edit.
/// A completed reference trip used 6,637 heap pages with compact UI backing.
/// Request 7,168 pages before enrollment. This does not load or draw a scene.
/// Drop returns the block to the native heap, whose committed prefix remains
/// mapped. The reader also checks the actual table images at every cut.
#[cfg(all(
    feature = "dawn-virgl-city-first",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) fn reserve_first_flight_workspace() {
    let mut workspace = alloc::vec::Vec::<u8>::new();
    if workspace.try_reserve_exact(FIRST_FLIGHT_BYTES).is_ok() {
        core::hint::black_box((workspace.as_ptr(), workspace.capacity()));
        drop(workspace);
        FIRST_FLIGHT_RESERVATION.store(FIRST_FLIGHT_BYTES as u64, Ordering::Release);
    }
}

#[cfg(any(test, feature = "dawn-virgl-city-first"))]
impl SkyReceipt {
    fn first_flight(
        &mut self,
        frame: CompletedDawnFrame,
        owner: u64,
        ready: u64,
        count: u32,
        workspace: u64,
    ) {
        self.0.fill(0);
        if !frame.valid(owner, ready)
            || workspace != FIRST_FLIGHT_BYTES as u64
            || u64::from(count) > frame.work.ordinal
        {
            return;
        }
        let work = frame.work;
        let mut row = [0u64; 16];
        row[..9].copy_from_slice(&[
            u64::from_le_bytes(*b"KGFIRST1"),
            work.generation,
            work.ordinal,
            work.fence,
            work.first_submit,
            work.completed,
            work.counter_hz,
            u64::from(count),
            workspace,
        ]);
        row[15] = row[..15].iter().fold(0u64, |v, x| v.rotate_left(7) ^ x);
        self.0 = row;
    }
}

static UHD_RECEIPT: spin::Mutex<SkyReceipt> = spin::Mutex::new(SkyReceipt([0; 16]));
static SKY_RECEIPT: spin::Mutex<SkyReceipt> = spin::Mutex::new(SkyReceipt([0; 16]));
// Always lock sky before scanout. These records are diagnostic-only, and
// are never consulted to decide GPU health, queue retirement or DMA custody.
fn clear_flight_receipts() {
    let mut sky = SKY_RECEIPT.lock();
    sky.0.fill(0);
    if virgl_composition::raster::SPLIT {
        UHD_RECEIPT.lock().0.fill(0);
        #[cfg(feature = "dawn-virgl-city-first")]
        FIRST_FLIGHT_RECEIPT.lock().0.fill(0);
    }
}
static LAST_SUBMISSION: spin::Mutex<Option<CompletedDawnFrame>> = spin::Mutex::new(None);
/// Last frame already admitted when the client commits. A later completed
/// ordinal includes a fresh compositor snapshot and may pace the next buffer.
pub(crate) fn dawn_frame_callback_frontier() -> Option<(u64, u64)> {
    if !dawn_grains_available() {
        return None;
    }
    let rt = try_lock_runtime("dawn_frame_callback")?;
    let frame = rt.virgl_composition.as_ref()?.pipeline.frame_facts()?;
    Some((rt.lifecycle_generation, u64::from(frame.ordinal)))
}
pub(crate) fn latest_dawn_submission() -> Option<abi::klog2::KlogDawnFrameSubmissionV1> {
    LAST_SUBMISSION.lock().as_ref().map(|f| f.work)
}

pub(crate) fn resident_city_geometry(width: i32, height: i32) -> bool {
    let Some(slot) = GPU_LIFECYCLE.try_lock() else {
        return false;
    };
    let GpuLifecycleSlotV1::Active { runtime, .. } = &*slot else {
        return false;
    };
    let (w, h) = runtime.desktop_extent();
    width > 0
        && height > 0
        && width as u32 <= w
        && height as u32 <= h
        && runtime
            .virgl_composition
            .as_ref()
            .is_some_and(|s| s.pipeline.has_resident_world())
}
pub(crate) fn resident_scene_stats() -> Option<(u32, virgl_composition::WorldStats)> {
    let rt = try_lock_runtime("scene_samples")?;
    let pipeline = &rt.virgl_composition.as_ref()?.pipeline;
    Some((pipeline.resident_scene_samples(), pipeline.world_stats()))
}
pub(crate) fn scene_work_since(start: u64) {
    SCENE_WORK.fetch_add(ui_runtime::rdtsc().saturating_sub(start), Ordering::Relaxed);
}
static DRAW_CPU_START: AtomicU64 = AtomicU64::new(0);
// Cleared before every compositor draw. Only a new successful submission
// fills this slot. A deferred damage request never inherits the previous
// flight's ordinal, even if it returns success to its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubmittedDraw {
    pub id: (u64, u64),
    // Layer, playhead and two actor uniforms of the projection selected for
    // this submission. None when staging software pixels or an audit.
    pub projection: Option<(u8, [u32; 3])>,
}
static DRAW_SUBMISSION: spin::Mutex<Option<SubmittedDraw>> = spin::Mutex::new(None);
pub(crate) fn submitted_dawn_draw() -> Option<SubmittedDraw> {
    *DRAW_SUBMISSION.lock()
}
pub(crate) struct DawnDrawClock;
impl Drop for DawnDrawClock {
    fn drop(&mut self) {
        DRAW_CPU_START.store(0, Ordering::Relaxed);
    }
}
pub(crate) fn dawn_draw_clock(ticks: u64) -> DawnDrawClock {
    *DRAW_SUBMISSION.lock() = None;
    SCENE_WORK.store(0, Ordering::Relaxed);
    DRAW_CPU_START.store(ticks, Ordering::Relaxed);
    DawnDrawClock
}
pub(crate) fn dawn_desktop_active() -> bool {
    DAWN_DESKTOP_OWNER.load(Ordering::Acquire) != 0 && GPU_HEALTHY.load(Ordering::Acquire)
}
pub(crate) fn dawn_desktop_warming() -> bool {
    let owner = DAWN_DESKTOP_OWNER.load(Ordering::Acquire);
    owner != 0
        && DAWN_READY_OWNER.load(Ordering::Acquire) != owner
        && GPU_HEALTHY.load(Ordering::Acquire)
}
/// The session ended while its owner stays (the display changed size): what
/// the desktop published for it, and what it said it could take, belong to
/// the old output. The next session says again what it takes.
fn forget_dawn_session() {
    DAWN_READY_OWNER.store(0, Ordering::Release);
    INK_AUDITED.store(0, Ordering::Release);
    *LAST_SUBMISSION.lock() = None;
    clear_flight_receipts();
    *DRAW_SUBMISSION.lock() = None;
    DAWN_GRAIN_OWNER.store(0, Ordering::Release);
    BOOT_CAPACITY.store(0, Ordering::Release);
    *DAWN_BOOT_IMAGE.lock() = None;
    *DAWN_GRAINS.lock() = None;
    *SHELL_INK.lock() = None;
    *CLIENT_CURSOR.lock() = None;
    *PRESENTED_CURSOR.lock() = None;
}
pub fn activate_dawn_desktop(generation: u64) {
    if DAWN_DESKTOP_OWNER.swap(generation, Ordering::AcqRel) != generation {
        forget_dawn_session();
    }
}

pub fn update_dawn_light(colors: Option<[[u8; 3]; 3]>, motion: bool, now: u64, animate: bool) {
    *DAWN_APPEARANCE.lock() = (colors, motion);
    if !animate
        || colors.is_none()
        || !motion
        || !GPU_HEALTHY.load(Ordering::Acquire)
        || now.saturating_sub(LAST_DESKTOP_PRESENT_MS.load(Ordering::Relaxed)) < 33
    {
        return;
    }
    if let Some(mut rt) = try_lock_runtime("dawn_light")
        && rt.render_path == GpuRenderPathV1::DawnBackdrop
        && DAWN_DESKTOP_OWNER.load(Ordering::Acquire) == rt.lifecycle_generation
        && !rt.dawn_ui_pixels.is_empty()
        && let Err(error) = rt.present_dawn_desktop(None)
    {
        if let Some(s) = &mut rt.virgl_composition {
            s.invalidate(error);
        }
        mark_unhealthy("dawn_desktop_animation_failed");
    }
}

/// Low-resolution emitter intensities. The desktop fragment shader filters
/// the light field at scanout resolution; the CPU UI stays crisp in pass two.
fn dawn_light_field(time_ms: u64, colors: Option<[[u8; 3]; 3]>) -> [u8; 16 * 16 * 4] {
    let phase = (time_ms % 12000) as f32 * (core::f32::consts::TAU / 12000.);
    let (cx, cy) = (7.5 + 5. * libm::sinf(phase), 7.5 + 4. * libm::cosf(phase));
    let mut pixels = [0; 16 * 16 * 4];
    for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i % 16) as f32, (i / 16) as f32);
        let warm = (1. - ((x - cx) * (x - cx) + (y - cy) * (y - cy)) / 48.).clamp(0., 1.);
        let cool = (1. - ((x + cx - 15.) * (x + cx - 15.) + (y + cy - 15.) * (y + cy - 15.)) / 60.)
            .clamp(0., 1.);
        let [base, hot, cold] = colors.unwrap_or([[0; 3]; 3]);
        for (i, channel) in [2, 1, 0].into_iter().enumerate() {
            p[i] = (6.
                + f32::from(base[channel]) * 0.08
                + f32::from(hot[channel]) * warm * 0.73
                + f32::from(cold[channel]) * cool * 0.8)
                .min(255.) as u8;
        }
        p[3] = 255;
    }
    pixels
}

/// The compositor publishes one immutable particle buffer and the time for the
/// next admitted frame. Retaining the Arc prevents reuse while the GPU uploads it.
#[derive(Clone)]
pub(crate) struct DawnGrainFrame {
    pub preparing: bool,
    pub started_ms: u64,
    pub reference: fn(&mut [u32], usize, usize, [i32; 4], u8, f32, [[f32; 4]; 3], &[u8]) -> bool,
    pub data: alloc::sync::Arc<alloc::vec::Vec<u8>>,
    pub motion: u8,
    pub time: f32,
    pub palette: [[f32; 4]; 3],
    pub shell: [i32; 4],
}
static DAWN_GRAINS: spin::Mutex<Option<DawnGrainFrame>> = spin::Mutex::new(None);
static DAWN_GRAIN_OWNER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dawn_grains_available() -> bool {
    let owner = DAWN_GRAIN_OWNER.load(Ordering::Acquire);
    owner != 0
        && owner == DAWN_DESKTOP_OWNER.load(Ordering::Acquire)
        && GPU_HEALTHY.load(Ordering::Acquire)
}
pub(crate) fn publish_dawn_grains(frame: DawnGrainFrame) -> bool {
    let len = frame.data.len();
    if !dawn_grains_available()
        || len <= virgl_composition::GRAIN_QUAD_BYTES
        || len > virgl_composition::GRAIN_BUFFER_BYTES
        || (len - virgl_composition::GRAIN_QUAD_BYTES) % virgl_composition::GRAIN_BYTES != 0
        || frame.motion > 2
        || !frame.time.is_finite()
    {
        return false;
    }
    *DAWN_GRAINS.lock() = Some(frame);
    true
}
pub(crate) fn clear_dawn_grains(data: &alloc::sync::Arc<alloc::vec::Vec<u8>>) {
    let mut current = DAWN_GRAINS.lock();
    if current
        .as_ref()
        .is_some_and(|f| alloc::sync::Arc::ptr_eq(&f.data, data))
    {
        *current = None;
    }
}
pub(crate) use virgl_composition::daylight::CloudBand;
pub(crate) use virgl_composition::{
    CARRY_QUAD_IDS, MAX_WINDOW_QUADS, Projection as DawnProjection, SHARED_CURSOR_ID,
    SOFT_CURSOR_ID, SharedView, TERMINAL_CELLS_ID, TextureRegion, WindowQuad, omit_idle_sprite,
};

include!("shared_surface.rs");

/// The compositor may write the window atlas only after the preceding flush
/// has returned ownership of its DMA range. The callback cannot retain it.
pub(crate) fn stage_dawn_windows(
    prepare: impl FnOnce(
        &mut [u32],
        usize,
        usize,
        usize,
        &[WindowQuad],
        &mut [WindowQuad; MAX_WINDOW_QUADS],
        &[Option<abi::klog2::DawnSurfaceCommit>],
        &mut dyn FnMut(SharedSurfaceUpload, bool, bool) -> bool,
    ) -> Option<(usize, Option<TextureRegion>)>,
) -> bool {
    let owner = DAWN_READY_OWNER.load(Ordering::Acquire);
    if owner == 0 || !GPU_HEALTHY.load(Ordering::Acquire) {
        return false;
    }
    let Some(mut rt) = try_lock_runtime("dawn_windows") else {
        return false;
    };
    if rt.lifecycle_generation != owner || rt.dawn_flight.is_some() {
        return false;
    }
    let Some(session) = rt.virgl_composition.as_ref() else {
        return false;
    };
    let Some(geometry) = session.pipeline.atlas_geometry() else {
        return false;
    };
    let Some((iova, bytes)) = session.pipeline.atlas_backing() else {
        return false;
    };
    let Some(facts) = session.pipeline.frame_facts() else {
        return false;
    };
    if session.pipeline.phase() != virgl_composition::Phase::Ready
        || session.pipeline.pending().is_some()
        || facts.flush.is_none()
        || session.last_terminal.is_none_or(|t| {
            Some(t.queue.fence_id) != facts.flush.map(|v| v.fence_id)
                && Some(t.queue.fence_id) != session.shared_detached
        })
    {
        return false;
    }
    let Some(arena) = rt.composition_backing() else {
        return false;
    };
    let Some(offset) = iova
        .checked_sub(arena.dma_base)
        .and_then(|n| usize::try_from(n).ok())
    else {
        return false;
    };
    if geometry.stride.checked_mul(geometry.height) != Some(bytes)
        || offset
            .checked_add(bytes as usize)
            .is_none_or(|end| end > arena.layout.queue_offset())
    {
        return false;
    }
    fence(Ordering::Acquire);
    let pixels = unsafe {
        core::slice::from_raw_parts_mut((arena.cpu_base + offset) as *mut u32, bytes as usize / 4)
    };
    let mut scene = [WindowQuad::default(); MAX_WINDOW_QUADS];
    let mut previous = [WindowQuad::default(); MAX_WINDOW_QUADS];
    let count = session.pipeline.windows().len();
    previous[..count].copy_from_slice(session.pipeline.windows());
    let published = session.published_surfaces;
    let prepared = prepare(
        pixels,
        geometry.width as usize,
        geometry.height as usize,
        geometry.stride as usize / 4,
        &previous[..count],
        &mut scene,
        &published,
        &mut |source, reuse, sample| {
            (reuse || rt.upload_shared_surface(&source))
                && (!sample || rt.capture_shared_reference(&source))
        },
    );
    fence(Ordering::Release);
    let (n, damage) = prepared.unwrap_or((0, None));
    rt.virgl_composition
        .as_mut()
        .unwrap()
        .pipeline
        .set_windows(&scene[..n], damage)
        .is_ok()
        && prepared.is_some()
}
/// The settled shell and value transitions reuse the particle vertex buffer
/// and material texture in frames in which no particle effect owns them.
#[derive(Clone)]
pub(crate) struct DawnInkFrame {
    /// The shell explicitly requested an unobstructed cinematic camera.
    pub cinema: bool,
    pub scene: Option<[u32; 2]>,
    pub world: Option<DawnProjection>,
    pub clouds: Option<CloudBand>,
    /// When crossing from the desktop the retained UI is the *input*,
    /// not the render target. Strength ranges from desktop 0 to city 256.
    pub passage: Option<u32>,
    pub vertices: alloc::sync::Arc<alloc::vec::Vec<u8>>,
    pub material: DawnBootImage,
    pub hole: [i32; 4],
    pub reference: Option<alloc::sync::Arc<alloc::vec::Vec<u32>>>,
}
static SHELL_INK: spin::Mutex<Option<DawnInkFrame>> = spin::Mutex::new(None);
static INK_AUDITED: AtomicU64 = AtomicU64::new(0);
pub(crate) fn ink_needs_reference() -> bool {
    cfg!(feature = "dawn-virgl-motion")
        && INK_AUDITED.load(Ordering::Acquire) != DAWN_READY_OWNER.load(Ordering::Acquire)
}
pub(crate) fn set_dawn_ink(frame: Option<DawnInkFrame>) {
    *SHELL_INK.lock() = frame;
}
pub(crate) fn dawn_ink_active() -> bool {
    SHELL_INK.lock().is_some()
}

/// A retained Ink desktop may advance without first rasterizing the
/// same shell into the software window. Never defer a readback witness,
/// the first frame of a new pipeline, a boot image, or a particle effect.
pub(crate) fn can_retain_dawn_ink() -> bool {
    dawn_ink_active() && can_start_dawn_ink()
}
pub(crate) fn can_start_dawn_ink() -> bool {
    if !dawn_grains_available()
        || ink_needs_reference()
        || dawn_boot_active()
        || DAWN_GRAINS.lock().is_some()
    {
        return false;
    }
    let Some(slot) = GPU_LIFECYCLE.try_lock() else {
        return false;
    };
    let GpuLifecycleSlotV1::Active { runtime, .. } = &*slot else {
        return false;
    };
    runtime.virgl_composition.as_ref().is_some_and(|session| {
        let pipeline = &session.pipeline;
        // A CPU fallback on one frame must not permanently exclude the
        // following city frame. The next input is an entire new Ink list.
        pipeline.grain_capacity() > 0
            && pipeline.boot_backing().is_some()
            && pipeline
                .frame_facts()
                .is_some_and(|f| !pipeline.pixel_witness_required(f.ordinal))
    })
}

#[derive(Clone)]
pub(crate) struct DawnBootImage {
    pub texture_width: usize,
    pub pixels: alloc::sync::Arc<alloc::vec::Vec<u32>>,
    pub shell: [i32; 4],
    pub band_y: i32,
    pub band_height: i32,
    pub uniforms: [f32; 48],
}
static DAWN_BOOT_IMAGE: spin::Mutex<Option<DawnBootImage>> = spin::Mutex::new(None);
static BOOT_CAPACITY: AtomicU64 = AtomicU64::new(0);
pub(crate) fn dawn_boot_available(w: usize, h: usize) -> bool {
    let size = BOOT_CAPACITY.load(Ordering::Acquire);
    dawn_grains_available() && w as u64 <= size >> 32 && h as u64 <= size & 0xffffffff
}
pub(crate) fn dawn_boot_active() -> bool {
    DAWN_BOOT_IMAGE.lock().is_some()
}
pub(crate) fn publish_boot_image(frame: DawnBootImage) {
    *DAWN_BOOT_IMAGE.lock() = Some(frame);
}
pub(crate) fn clear_boot_image(image: &alloc::sync::Arc<alloc::vec::Vec<u32>>) {
    let mut frame = DAWN_BOOT_IMAGE.lock();
    if frame
        .as_ref()
        .is_some_and(|f| alloc::sync::Arc::ptr_eq(&f.pixels, image))
    {
        *frame = None;
    }
}
type WindowReference = (
    alloc::vec::Vec<u32>,
    alloc::vec::Vec<u32>,
    alloc::vec::Vec<u8>,
    Sha256,
);
struct GrainReadback {
    generation: u64,
    ordinal: u32,
    width: u32,
    height: u32,
    readback: u64,
    layer: DawnGrainFrame,
    base: alloc::vec::Vec<u32>,
    actual: alloc::vec::Vec<u32>,
}
static GRAIN_READBACK: spin::Mutex<Option<GrainReadback>> = spin::Mutex::new(None);

/// The diagnostic owns both copied images. Only the DMA read is on the frame
/// fence. The CPU reference, hashes and publication run after the effect.
pub(crate) fn compare_idle_dawn_sample() {
    if !cfg!(feature = "dawn-virgl-motion") || DAWN_GRAINS.lock().is_some() {
        return;
    }
    let Some(job) = GRAIN_READBACK.lock().take() else {
        return;
    };
    let layer = &job.layer;
    let mut image = alloc::vec::Vec::new();
    if image.try_reserve_exact(job.base.len()).is_err() {
        return;
    }
    image.extend_from_slice(&job.base);
    if !(layer.reference)(
        &mut image,
        job.width as usize,
        job.height as usize,
        layer.shell,
        layer.motion,
        layer.time,
        layer.palette,
        &layer.data,
    ) {
        return;
    }
    let mut scene = Sha256::new();
    scene.update(b"Dawn.GrainLayer.v1");
    scene.update(job.width.to_le_bytes());
    scene.update(job.height.to_le_bytes());
    scene.update([layer.motion]);
    scene.update(layer.time.to_le_bytes());
    for f in layer.palette.iter().flatten() {
        scene.update(f.to_le_bytes());
    }
    for v in layer.shell {
        scene.update(v.to_le_bytes());
    }
    scene.update(layer.data.as_slice());
    let result = compare_sample_pixels(
        abi::klog2::KlogEventId::DawnPixelComparison,
        job.generation,
        job.ordinal,
        job.width,
        job.readback,
        &job.base,
        &image,
        scene,
        None,
        |i| job.actual[i],
    );
    if result.flat_max > 0 || result.edge_max > 1 {
        crate::serial_println!(
            "[Dawn][grain-diagnostic] frame={} motion={} time_bits={:08x} particles={} shell={:?}",
            job.ordinal,
            layer.motion,
            layer.time.to_bits(),
            (layer.data.len() - 288) / 64,
            layer.shell
        );
    }
}
fn compare_sample_pixels(
    event: abi::klog2::KlogEventId,
    generation: u64,
    ordinal: u32,
    width: u32,
    readback_fence: u64,
    base: &[u32],
    image: &[u32],
    mut scene: Sha256,
    coverage: Option<&[u8]>,
    read: impl Fn(usize) -> u32,
) -> abi::klog2::KlogDawnPixelComparisonV1 {
    let (mut cpu, mut gpu) = (Sha256::new(), Sha256::new());
    let (mut flat, mut edge, mut touched) = (0u8, 0u8, 0u32);
    let mut base_hash = Sha256::new();
    let mut worst = (0, 0, 0, 0, 0);
    // Read each completed DMA row exactly once. Batch the immutable bytes
    // so sampled frames do not pay a SHA function call for every pixel.
    for (chunk, (under, expected)) in base.chunks(128).zip(image.chunks(128)).enumerate() {
        let mut actual_bytes = [0u8; 512];
        let mut expected_bytes = [0u8; 512];
        let mut lower_bytes = [0u8; 512];
        for (j, (&lo, &ex)) in under.iter().zip(expected).enumerate() {
            let i = chunk * 128 + j;
            let actual = read(i);
            let (a, e) = (actual.to_le_bytes(), ex.to_le_bytes());
            let delta = (0..4).map(|c| a[c].abs_diff(e[c])).max().unwrap_or(0);
            if lo != ex {
                touched += 1;
            }
            if coverage.map_or(lo != ex, |mask| mask[i] != 0) {
                edge = edge.max(delta);
            } else {
                if ((event == abi::klog2::KlogEventId::DawnDesktopComparison && ordinal == 1)
                    || event == abi::klog2::KlogEventId::DawnInkComparison)
                    && delta > flat
                {
                    crate::serial_println!(
                        "[Dawn][flat-pixel] x={} y={} lower={:08x} expected={:08x} actual={:08x}",
                        i % width as usize,
                        i / width as usize,
                        lo,
                        ex,
                        actual
                    );
                }
                flat = flat.max(delta);
            }
            if delta > worst.0 {
                worst = (delta, i, lo, ex, actual);
            }
            actual_bytes[j * 4..j * 4 + 4].copy_from_slice(&a);
            expected_bytes[j * 4..j * 4 + 4].copy_from_slice(&e);
            lower_bytes[j * 4..j * 4 + 4].copy_from_slice(&lo.to_le_bytes());
        }
        let bytes = under.len() * 4;
        base_hash.update(&lower_bytes[..bytes]);
        cpu.update(&expected_bytes[..bytes]);
        gpu.update(&actual_bytes[..bytes]);
    }
    if worst.0 > 1 {
        crate::serial_println!(
            "[Dawn][pixel-diagnostic] window={} frame={} x={} y={} base={:08x} cpu={:08x} gpu={:08x}",
            u32::from(coverage.is_some()),
            ordinal,
            worst.1 % width as usize,
            worst.1 / width as usize,
            worst.2,
            worst.3,
            worst.4
        );
    }
    scene.update(base_hash.finalize());
    let result = abi::klog2::KlogDawnPixelComparisonV1 {
        generation,
        ordinal: u64::from(ordinal),
        readback_fence,
        flat_max: flat as u32,
        edge_max: edge as u32,
        touched,
        pixels: image.len() as u32,
        scene: scene.finalize().into(),
        cpu: cpu.finalize().into(),
        gpu: gpu.finalize().into(),
    };
    crate::trace::klog2::emit_dawn_pixel_comparison(event, &result);
    result
}
static PREPARED_EFFECT: AtomicU64 = AtomicU64::new(0);
pub(crate) fn dawn_preparation_completed(effect: u64) -> bool {
    effect != 0 && PREPARED_EFFECT.load(Ordering::Acquire) == effect
}
fn record_particle_completion(frame: &abi::klog2::KlogDawnGpuFrameV1, preparing: bool) {
    if preparing
        && PREPARED_EFFECT.swap(frame.effect_start_ms, Ordering::AcqRel) == frame.effect_start_ms
    {
        // Other damage may re-present the held table. Only the first
        // completed time-zero frame created this preparation.
        return;
    }
    crate::trace::klog2::emit_dawn_gpu_frame(frame, preparing);
}
struct DesktopFlight {
    preparing: bool,
    metric: Option<abi::klog2::KlogDawnGpuFrameV1>,
    light: [u8; 16 * 16 * 4],
    submitted_ms: u64,
}

/// Progress the frame even if the shell is idle. At most one request can own
/// the control ring. A busy device yields to input until its next used entry.
pub(crate) fn dawn_frame_in_flight() -> bool {
    if DAWN_DESKTOP_OWNER.load(Ordering::Acquire) == 0 || !GPU_HEALTHY.load(Ordering::Acquire) {
        return false;
    }
    GPU_LIFECYCLE.try_lock().is_some_and(
        |s| matches!(&*s,GpuLifecycleSlotV1::Active{runtime,..} if runtime.dawn_flight.is_some()),
    )
}

pub(crate) fn poll_dawn_desktop() -> bool {
    if DAWN_DESKTOP_OWNER.load(Ordering::Acquire) == 0 || !GPU_HEALTHY.load(Ordering::Acquire) {
        return false;
    }
    let Some(mut lifecycle) = GPU_LIFECYCLE.try_lock() else {
        return false;
    };
    let GpuLifecycleSlotV1::Active { runtime: rt, .. } = &mut *lifecycle else {
        return false;
    };
    if rt.render_path != GpuRenderPathV1::DawnBackdrop || rt.dawn_flight.is_none() {
        return false;
    }
    match rt.poll_desktop_flight(false) {
        Ok(ready) => ready && rt.dawn_pending_damage.is_some(),
        Err(error) => {
            if let Some(s) = rt.virgl_composition.as_mut() {
                s.invalidate(error);
            }
            mark_unhealthy("dawn_desktop_frame_completion_failed");
            false
        }
    }
}

impl GpuRuntime {
    fn desktop_admits_animation(&self) -> bool {
        self.dawn_flight.is_none()
    }
    fn poll_desktop_flight(&mut self, drain: bool) -> Result<bool, virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        let cpu_start = ui_runtime::rdtsc();
        let Some(mut flight) = self.dawn_flight.take() else {
            return Ok(true);
        };
        let ui = core::mem::take(&mut self.dawn_ui_pixels);
        let result = (|| {
            // Two uploads, optional vertex upload, packed draws, then flush.
            // Walk immediately available completions; never spin on a pending fence.
            for _ in 0..virgl_composition::FLIGHT_STEPS {
                let session = &self
                    .virgl_composition
                    .as_ref()
                    .ok_or(Error::Order)?
                    .pipeline;
                if let Some(command) = session.pending() {
                    if drain
                        && !self
                            .finish_synchronous_controlq(SUBMIT_SPIN_LIMIT, SUBMIT_TIME_BUDGET_MS)
                    {
                        return Err(Error::Response);
                    }
                    match self.poll_controlq_once() {
                        GpuControlqObservationV1::Completed { .. } => {
                            self.complete_composition_command(command)?;
                            continue;
                        }
                        GpuControlqObservationV1::NotifySubmitted(_) => {
                            if orchestrator::monotonic_ms().saturating_sub(flight.submitted_ms)
                                > SUBMIT_TIME_BUDGET_MS
                            {
                                self.controlq_indeterminate(
                                    GpuControlqFailureV1::TerminalCompletionUnconfirmed,
                                );
                                return Err(Error::Response);
                            }
                            return Ok(false);
                        }
                        _ => return Err(Error::Response),
                    }
                }
                match session.phase() {
                    Phase::Staging(_) => {
                        let inputs = session.frame_facts().ok_or(Error::Order)?.inputs;
                        let geometries = session.config().sources;
                        let pixels = [flight.light.as_slice(), ui.as_slice()];
                        self.stage_composition(core::array::from_fn(|i| CompositionSourceV1 {
                            pixels: pixels[i],
                            geometry: geometries[i],
                            identity: inputs[i].identity,
                            x: inputs[i].x,
                            y: inputs[i].y,
                        }))?;
                    }
                    Phase::SceneInit(_)
                    | Phase::WorldInit(_)
                    | Phase::WorldTransfer(_)
                    | Phase::WorldCopy(_)
                    | Phase::Shader { kind: 10.., .. }
                    | Phase::BootTransfer
                    | Phase::WindowTransfer
                    | Phase::WindowDraw(_)
                    | Phase::Frame(_)
                    | Phase::GrainTransfer
                    | Phase::DesktopDraw => {
                        self.begin_composition_command()?;
                        flight.submitted_ms = orchestrator::monotonic_ms();
                    }
                    Phase::Ready => {
                        if let Some(mut metric) = flight.metric.take() {
                            metric.completed = ui_runtime::rdtsc();
                            metric.cpu_ticks = metric
                                .cpu_ticks
                                .saturating_add(metric.completed.saturating_sub(cpu_start));
                            let facts = self
                                .virgl_composition
                                .as_ref()
                                .ok_or(Error::Order)?
                                .pipeline
                                .frame_facts()
                                .ok_or(Error::Order)?;
                            metric.fence = facts.flush.ok_or(Error::Order)?.fence_id;
                            record_particle_completion(&metric, flight.preparing);
                        }
                        self.record_dawn_submission();
                        COMPLETED_VIRGL_FLUSHES.fetch_add(1, Ordering::Release);
                        LAST_DESKTOP_PRESENT_MS
                            .store(orchestrator::monotonic_ms(), Ordering::Relaxed);
                        return Ok(true);
                    }
                    _ => return Err(Error::Order),
                }
            }
            Err(Error::Order)
        })();
        self.dawn_ui_pixels = ui;
        if !matches!(result, Ok(true)) {
            if let Some(ref mut metric) = flight.metric {
                metric.cpu_ticks = metric
                    .cpu_ticks
                    .saturating_add(ui_runtime::rdtsc().saturating_sub(cpu_start));
            }
            self.dawn_flight = Some(flight);
        }
        result
    }
    fn record_dawn_submission(&mut self) {
        // If a later frame has no completion facts, an earlier material
        // must not stand in for it. Also cleared on session retirement.
        clear_flight_receipts();
        let Some(s) = self.virgl_composition.as_mut() else {
            return;
        };
        let Some(f) = s.pipeline.frame_facts().and_then(|f| f.flush) else {
            return;
        };
        let mut work = s.work;
        work.fence = f.fence_id;
        work.completed = ui_runtime::rdtsc();
        if work.first_submit == 0 || work.counter_hz == 0 || work.completed < work.first_submit {
            return;
        }
        let micros =
            (work.completed - work.first_submit).saturating_mul(1_000_000) / work.counter_hz;
        let scene_us = work.scene_ticks.saturating_mul(1_000_000) / work.counter_hz;
        s.pipeline
            .record_world_flush(micros, work.uploaded_bytes, scene_us);
        *PRESENTED_CURSOR.lock() = s
            .pipeline
            .windows()
            .iter()
            .find(|w| w.id == SHARED_CURSOR_ID)
            .and_then(|_| client_cursor())
            .and_then(|cursor| cursor.source);
        let frame = CompletedDawnFrame { work };
        *LAST_SUBMISSION.lock() = Some(frame);
        #[cfg(feature = "dawn-virgl-city-first")]
        if self.scanout_set && self.scanout_resource_id == self.resource_id {
            let mut receipt = FIRST_FLIGHT_RECEIPT.lock();
            if GPU_HEALTHY.load(Ordering::Acquire) {
                receipt.first_flight(
                    frame,
                    DAWN_DESKTOP_OWNER.load(Ordering::Acquire),
                    DAWN_READY_OWNER.load(Ordering::Acquire),
                    s.pipeline.world_stats().frames,
                    FIRST_FLIGHT_RESERVATION.load(Ordering::Acquire),
                );
                core::hint::black_box(&receipt.0);
            }
        }
        if let Some(sky) = s.sky {
            let mut receipt = SKY_RECEIPT.lock();
            if GPU_HEALTHY.load(Ordering::Acquire) {
                receipt.set(
                    frame,
                    DAWN_DESKTOP_OWNER.load(Ordering::Acquire),
                    DAWN_READY_OWNER.load(Ordering::Acquire),
                    Some(sky),
                );
                core::hint::black_box(&receipt.0);
                if virgl_composition::raster::SPLIT
                    && self.scanout_set
                    && self.scanout_resource_id == self.resource_id
                    && (self.scanout_w, self.scanout_h) == (self.fb_w, self.fb_h)
                    && let Some(geometry) =
                        s.pipeline.completed_projection(work.ordinal, work.fence)
                    && let Some(info) = framebuffer::fb_info()
                {
                    let mut scanout = UHD_RECEIPT.lock();
                    scanout.scanout(
                        &receipt,
                        (info.width, info.height),
                        (self.scanout_w, self.scanout_h),
                        geometry,
                    );
                    core::hint::black_box(&scanout.0);
                }
            }
        }
        if work.ordinal <= 4 || work.ordinal.is_multiple_of(128) {
            crate::trace::klog2::emit_dawn_submission(&work);
        }
    }
    fn read_finished_pixels(&self) -> Result<alloc::vec::Vec<u32>, virgl_composition::Error> {
        use virgl_composition::Error;
        let (width, height, stride) = (
            self.fb_w as usize,
            self.fb_h as usize,
            self.fb_pitch as usize / 4,
        );
        let count = width.checked_mul(height).ok_or(Error::Geometry)?;
        if width == 0
            || width > stride
            || stride
                .checked_mul(height)
                .is_none_or(|n| n > self.fb_bytes as usize / 4)
        {
            return Err(Error::Geometry);
        }
        let mut base = alloc::vec::Vec::<u32>::new();
        base.try_reserve_exact(count)
            .map_err(|_| backing_site(line!()))?;
        fence(Ordering::Acquire);
        // The transfer fence returned exclusive ownership of ordinary DMA
        // RAM. Copy to private, initialized rows before another request.
        for y in 0..height {
            unsafe {
                ptr::copy_nonoverlapping(
                    (self.fb_base_uva as *const u32).add(y * stride),
                    base.as_mut_ptr().add(y * width),
                    width,
                );
            }
        }
        unsafe {
            base.set_len(count);
        }
        Ok(base)
    }
    fn read_reference_base(
        &self,
    ) -> Result<(alloc::vec::Vec<u32>, alloc::vec::Vec<u32>), virgl_composition::Error> {
        let base = self.read_finished_pixels()?;
        let len = base.len();
        let mut image = alloc::vec::Vec::new();
        image
            .try_reserve_exact(len)
            .map_err(|_| backing_site(line!()))?;
        image.extend_from_slice(&base);
        Ok((base, image))
    }
    /// Independently shade the two original CPU-owned inputs. Neither the
    /// reference image nor its flat/edge mask reads any device output.
    fn compare_desktop_sources(
        &self,
        event: abi::klog2::KlogEventId,
        ordinal: u32,
        ui: &[u8],
        light: &[u8; 1024],
        opaque: bool,
        ink: Option<&DawnInkFrame>,
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::Error;
        let facts = self
            .virgl_composition
            .as_ref()
            .and_then(|s| s.pipeline.frame_facts())
            .ok_or(Error::Order)?;
        let fence = facts.readback.ok_or(Error::Order)?.fence_id;
        let (w, h, stride) = (
            self.fb_w as usize,
            self.fb_h as usize,
            self.fb_pitch as usize,
        );
        let len = w.checked_mul(h).ok_or(Error::Geometry)?;
        let mut base = alloc::vec::Vec::new();
        let mut expected = alloc::vec::Vec::new();
        let mut edges = alloc::vec::Vec::new();
        base.try_reserve_exact(len)
            .map_err(|_| backing_site(line!()))?;
        expected
            .try_reserve_exact(len)
            .map_err(|_| backing_site(line!()))?;
        edges
            .try_reserve_exact(len)
            .map_err(|_| backing_site(line!()))?;

        // The separable [1,2,1] kernel commutes with bilinear interpolation.
        // One extra clamped sample on each side represents edge texels.
        let mut blurred = [[[0f32; 3]; 18]; 18];
        for (y, row) in blurred.iter_mut().enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                for (dy, wy) in [1., 2., 1.].into_iter().enumerate() {
                    for (dx, wx) in [1., 2., 1.].into_iter().enumerate() {
                        let tx = (x + dx).saturating_sub(2).min(15);
                        let ty = (y + dy).saturating_sub(2).min(15);
                        for (c, v) in value.iter_mut().enumerate() {
                            *v += light[4 * (ty * 16 + tx) + c] as f32 * (wx * wy / 16.);
                        }
                    }
                }
            }
        }
        for y in 0..h {
            let v = (y as f32 + 0.5) * 16. / h as f32 + 0.5;
            let iy = v as usize;
            let fy = v - iy as f32;
            for x in 0..w {
                let u = (x as f32 + 0.5) * 16. / w as f32 + 0.5;
                let ix = u as usize;
                let fx = u - ix as f32;
                let offset = y * stride + x * 4;
                let texel = ui
                    .get(offset..offset + 4)
                    .ok_or_else(|| backing_site(line!()))?;
                let alpha = if opaque {
                    1.
                } else {
                    (0.78 + f32::from(texel[0].max(texel[1]).max(texel[2])) / 255.).min(1.)
                };
                let mut under = [255; 4];
                let mut out = [255; 4];
                let mut varying = false;
                for c in 0..3 {
                    let a = blurred[iy][ix][c];
                    let b = blurred[iy][ix + 1][c];
                    let d = blurred[iy + 1][ix][c];
                    let e = blurred[iy + 1][ix + 1][c];
                    varying |= a != b || a != d || a != e;
                    let top = a + (b - a) * fx;
                    let bot = d + (e - d) * fx;
                    under[c] = libm::roundf(top + (bot - top) * fy) as u8;
                    // Both premultiplied terms are blended in floating
                    // point; the render target quantizes their sum once.
                    let value = f32::from(texel[c]) * alpha + f32::from(under[c]) * (1. - alpha);
                    out[c] = libm::rintf(value) as u8;
                }
                base.push(u32::from_le_bytes(under));
                expected.push(u32::from_le_bytes(out));
                // Source text, arcs and strokes introduce their own edges,
                // independent of the lower light. Classify them from the
                // CPU renderer's neighboring RGB texels before any readback.
                let different = |other: usize| ui[other..other + 3] != texel[..3];
                let brush_edge = ink.is_some()
                    && ((x > 0 && different(offset - 4))
                        || (x + 1 < w && different(offset + 4))
                        || (y > 0 && different(offset - stride))
                        || (y + 1 < h && different(offset + stride)));
                edges.push(u8::from(brush_edge || (alpha < 1. && varying)));
            }
        }
        let mut scene = Sha256::new();
        if let Some(frame) = ink {
            scene.update(b"Dawn.ShellBrushes.v1");
            for v in frame.material.shell.into_iter().chain(frame.hole) {
                scene.update(v.to_le_bytes());
            }
            scene.update(frame.vertices.as_slice());
            for word in frame.material.pixels.iter() {
                scene.update(word.to_le_bytes());
            }
        }
        scene.update(b"Dawn.DesktopInputs.v1");
        scene.update(self.fb_w.to_le_bytes());
        scene.update(self.fb_h.to_le_bytes());
        scene.update(self.fb_pitch.to_le_bytes());
        scene.update([u8::from(opaque)]);
        scene.update(light);
        scene.update(ui);
        core::sync::atomic::fence(Ordering::Acquire);
        compare_sample_pixels(
            event,
            self.lifecycle_generation,
            ordinal,
            self.fb_w,
            fence,
            &base,
            &expected,
            scene,
            Some(&edges),
            |i| unsafe {
                ptr::read_volatile(
                    (self.fb_base_uva as *const u32).add(i / w * (stride / 4) + i % w),
                )
            },
        );
        Ok(())
    }
    fn reference_desktop_windows(&self) -> Result<WindowReference, virgl_composition::Error> {
        use virgl_composition::Error;
        let pipeline = &self
            .virgl_composition
            .as_ref()
            .ok_or(Error::Order)?
            .pipeline;
        let geometry = pipeline
            .atlas_geometry()
            .ok_or_else(|| backing_site(line!()))?;
        let atlas_stride = geometry.stride as usize / 4;
        let (iova, bytes) = pipeline
            .atlas_backing()
            .ok_or_else(|| backing_site(line!()))?;
        let arena = self
            .composition_backing()
            .ok_or_else(|| backing_site(line!()))?;
        let offset = iova
            .checked_sub(arena.dma_base)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| backing_site(line!()))?;
        if offset
            .checked_add(bytes as usize)
            .is_none_or(|n| n > arena.layout.queue_offset())
            || geometry.stride.checked_mul(geometry.height) != Some(bytes)
        {
            return Err(backing_site(line!()));
        }
        let (base, mut pixels) = self.read_reference_base()?;
        let mut edges = alloc::vec::Vec::new();
        edges
            .try_reserve_exact(pixels.len())
            .map_err(|_| backing_site(line!()))?;
        edges.resize(pixels.len(), 0);
        let mut scene = Sha256::new();
        scene.update(b"Dawn.WindowList.v1");
        let width = self.fb_w as usize;
        // The atlas is guest-owned and immutable between transfer and the final
        // flush. Sample the exact texel bytes uploaded in this lifecycle.
        let atlas = unsafe {
            core::slice::from_raw_parts((arena.cpu_base + offset) as *const u32, bytes as usize / 4)
        };
        for q in pipeline.windows() {
            for w in q.rect {
                scene.update(w.to_le_bytes());
            }
            for w in q.atlas {
                scene.update(w.to_le_bytes());
            }
            if let Some(view) = q.shared {
                for v in view.rect {
                    scene.update(v.to_le_bytes());
                }
                scene.update(view.alpha_mode.to_le_bytes());
                for pixel in &self
                    .virgl_composition
                    .as_ref()
                    .ok_or(Error::Order)?
                    .shared_reference[view.slot]
                {
                    scene.update(pixel.to_le_bytes());
                }
            }
            scene.update(q.id.to_le_bytes());
            scene.update(q.radius.to_le_bytes());
            scene.update(q.cell_row_origin.to_le_bytes());
            scene.update([q.focused as u8, q.server_frame as u8]);
            for v in q.slice {
                scene.update(v.to_le_bytes());
            }
            let [x, y, w, h] = q.rect;
            // The tile's own size: a nine-slice's image, else the quad's.
            let [slice, tw, th] = q.slice;
            let (tw, th) = if slice > 0 {
                (tw as i32, th as i32)
            } else {
                (w, h)
            };
            // The texel shown at `v` of `shown` pixels, as the shader and
            // `ShellCarryImageV1::pixel` pick it.
            let pick = |v: i32, shown: i32, own: i32| {
                let b = slice as i32;
                if b == 0 || v < b {
                    v
                } else if v >= shown - b {
                    v - (shown - own)
                } else {
                    b
                }
            };
            let r = q.radius as f32;
            // The border's color is the tile's own, halfway down its left
            // edge, as the shader takes it.
            let border = {
                let at =
                    (q.atlas[1] as usize + th as usize / 2) * atlas_stride + q.atlas[0] as usize;
                let [b, g, r, _] = atlas[at].to_le_bytes();
                [b, g, r]
            };
            for line in 0..th as usize {
                let start = (q.atlas[1] as usize + line) * atlas_stride + q.atlas[0] as usize;
                let row = &atlas[start..start + tw as usize];
                scene.update(unsafe {
                    core::slice::from_raw_parts(row.as_ptr().cast::<u8>(), row.len() * 4)
                });
            }
            let margin = if q.server_frame { 9 } else { 0 };
            for py in (y - margin).max(0)..(y + h + margin).min(self.fb_h as i32) {
                for px in (x - margin).max(0)..(x + w + margin).min(self.fb_w as i32) {
                    let lx = px - x;
                    let ly = py - y;
                    let dist = |shift: f32| {
                        let dx = (lx as f32 + 0.5 - w as f32 * 0.5).abs() - (w as f32 * 0.5 - r);
                        let dy =
                            (ly as f32 + 0.5 - h as f32 * 0.5 - shift).abs() - (h as f32 * 0.5 - r);
                        libm::sqrtf(dx.max(0.) * dx.max(0.) + dy.max(0.) * dy.max(0.))
                            + dx.max(dy).min(0.)
                            - r
                    };
                    let d = dist(0.);
                    let outer = (0.5 - d).clamp(0., 1.);
                    let inner = if q.server_frame {
                        (-0.5 - d).clamp(0., 1.)
                    } else {
                        outer
                    };
                    let shadow = if q.server_frame {
                        let a = (1. - 0.18 * dist(3.)).clamp(0., 1.);
                        0.22 * a * a
                    } else {
                        0.
                    };
                    let tex = if (0..w).contains(&lx) && (0..h).contains(&ly) {
                        let (sx, sy) = (pick(lx, w, tw), pick(ly, h, th));
                        atlas[(q.atlas[1] as usize
                            + (sy as usize + q.cell_row_origin as usize) % th as usize)
                            * atlas_stride
                            + q.atlas[0] as usize
                            + sx as usize]
                            .to_le_bytes()
                    } else {
                        [0; 4]
                    };
                    let tex = if let Some(view) = q.shared {
                        let [x, y, w, h] = view.rect;
                        if lx >= x && lx < x + w && ly >= y && ly < y + h {
                            let src = self
                                .virgl_composition
                                .as_ref()
                                .ok_or(Error::Order)?
                                .shared_reference[view.slot]
                                .get(((ly - y) * w + lx - x) as usize)
                                .ok_or_else(|| backing_site(line!()))?
                                .to_le_bytes();
                            let a = if view.alpha_mode == 0 {
                                255
                            } else {
                                u32::from(src[3])
                            };
                            core::array::from_fn(|c| {
                                let s = if c == 3 { a } else { u32::from(src[c]) };
                                let strength = if c != 3 && view.alpha_mode == 2 {
                                    a
                                } else {
                                    255
                                };
                                ((s * strength + u32::from(tex[c]) * (255 - a) + 127) / 255)
                                    .min(255) as u8
                            })
                        } else {
                            tex
                        }
                    } else {
                        tex
                    };
                    let ring = outer - inner;
                    let face = tex[3] as f32 / 255. * inner + ring;
                    let alpha = face + shadow * (1. - face);
                    if alpha <= 0. {
                        continue;
                    }
                    let index = py as usize * width + px as usize;
                    let dst = pixels[index].to_le_bytes();
                    let ch = |k: usize| {
                        (tex[k] as f32 * inner
                            + border[k] as f32 * ring
                            + dst[k] as f32 * (1. - alpha)
                            + 0.5)
                            .clamp(0., 255.) as u8
                    };
                    pixels[index] = u32::from_le_bytes([
                        ch(0),
                        ch(1),
                        ch(2),
                        (255. * alpha + dst[3] as f32 * (1. - alpha) + 0.5).min(255.) as u8,
                    ]);
                    edges[index] = u8::from(alpha < 1. || (ring > 0. && ring < 1.));
                }
            }
        }
        Ok((base, pixels, edges, scene))
    }
    fn compare_dawn_layer(
        &self,
        event: abi::klog2::KlogEventId,
        ordinal: u32,
        (base, image): (alloc::vec::Vec<u32>, alloc::vec::Vec<u32>),
        scene: Sha256,
        coverage: Option<&[u8]>,
    ) -> Result<abi::klog2::KlogDawnPixelComparisonV1, virgl_composition::Error> {
        let readback = self
            .virgl_composition
            .as_ref()
            .and_then(|s| s.pipeline.frame_facts())
            .and_then(|f| f.readback)
            .ok_or(virgl_composition::Error::Order)?;
        fence(Ordering::Acquire);
        let width = self.fb_w as usize;
        let stride = self.fb_pitch as usize / 4;
        Ok(compare_sample_pixels(
            event,
            self.lifecycle_generation,
            ordinal,
            self.fb_w,
            readback.fence_id,
            &base,
            &image,
            scene,
            coverage,
            |i| unsafe {
                ptr::read_volatile(
                    (self.fb_base_uva as *const u32).add(i / width * stride + i % width),
                )
            },
        ))
    }
    fn present_dawn_desktop(
        &mut self,
        damage: Option<VirtioGpuRect>,
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Error, Phase, SurfaceInput};
        if self.dawn_flight.is_some() {
            if let Some(rect) = damage {
                self.dawn_pending_damage = Some(
                    self.dawn_pending_damage
                        .map_or(rect, |p| union_rect(p, rect)),
                );
            }
            return Ok(());
        }
        // Finish the old frame before admitting animation. A coalesced client
        // update is part of the next frame; starting it here during fence
        // polling would starve the shell whenever the desktop stays dirty.
        let damage = match (damage, self.dawn_pending_damage.take()) {
            (Some(a), Some(b)) => Some(union_rect(a, b)),
            (current, pending) => current.or(pending),
        };
        let drawn = DRAW_CPU_START.load(Ordering::Relaxed);
        let cpu_start = if drawn == 0 {
            ui_runtime::rdtsc()
        } else {
            drawn
        };
        let light_geometry = CompositionGeometryV1 {
            width: 16,
            height: 16,
            stride: 64,
        };
        let ui_geometry = CompositionGeometryV1 {
            width: self.fb_w,
            height: self.fb_h,
            stride: self.fb_pitch,
        };
        if self.virgl_composition.is_none() {
            self.start_composition([light_geometry, ui_geometry])?;
        }
        let ordinal = self
            .virgl_composition
            .as_ref()
            .ok_or(Error::Order)?
            .pipeline
            .next_desktop_frame()?;
        let (colors, motion) = *DAWN_APPEARANCE.lock();
        let now = crate::orchestrator::monotonic_ms();
        let retained_ui = self
            .virgl_composition
            .as_mut()
            .ok_or(Error::Order)?
            .pipeline
            .desktop_material(colors.is_none())?;
        let mut reuse = damage.is_none() && retained_ui.is_some();
        let sampled = self
            .virgl_composition
            .as_ref()
            .ok_or(Error::Order)?
            .pipeline
            .pixel_witness_required(ordinal);
        let ink = if sampled || DAWN_GRAINS.lock().is_some() || DAWN_BOOT_IMAGE.lock().is_some() {
            None
        } else {
            SHELL_INK.lock().clone()
        };
        let passage = ink.as_ref().is_some_and(|f| f.passage.is_some());
        let restoring_ui = self
            .virgl_composition
            .as_ref()
            .is_some_and(|s| s.pipeline.ink && (ink.is_none() || (passage && !s.pipeline.passage)));
        reuse &= !restoring_ui;
        let arena = self
            .composition_backing()
            .ok_or_else(|| backing_site(line!()))?;
        // The private cache owns the logical desktop. The scanout and the
        // device input are still full-size and have their own bounds.
        use virgl_composition::raster;
        let len = self.fb_bytes as usize;
        let software_stride = self.software_stride();
        let (ui_w, ui_h) = self.desktop_extent();
        let split = self.split_output();
        let mut ui = core::mem::take(&mut self.dawn_ui_pixels);
        let mut projection = None;
        let result = (|| {
            let cache_len = if split { raster::BYTES } else { len };
            if ui.len() != cache_len {
                if retained_ui.is_some() {
                    return Err(Error::Staging);
                }
                ui.clear();
                ui.try_reserve_exact(cache_len)
                    .map_err(|_| backing_site(line!()))?;
                ui.resize(cache_len, 0);
            }
            let source = framebuffer::fb_base_uva().ok_or_else(|| backing_site(line!()))?;
            let full = VirtioGpuRect {
                x: 0,
                y: 0,
                width: self.fb_w,
                height: self.fb_h,
            };
            let rect = if sampled || restoring_ui || retained_ui.is_none() {
                full
            } else {
                damage.unwrap_or(full)
            };
            if !reuse
                && !sampled
                && !split
                && retained_ui.is_some()
                && u64::from(rect.width) * u64::from(rect.height) <= 4096
                && rect
                    .x
                    .checked_add(rect.width)
                    .is_some_and(|end| end <= self.fb_w)
                && rect
                    .y
                    .checked_add(rect.height)
                    .is_some_and(|end| end <= self.fb_h)
            {
                let stride = self.fb_pitch as usize;
                // A GPU-only time update can reuse a tiny unchanged CPU damage
                // box (including the software cursor). Never scan a large frame.
                reuse = (rect.y..rect.y + rect.height).all(|y| {
                    let column = rect.x as usize * 4;
                    let off = y as usize * stride + column;
                    let n = rect.width as usize * 4;
                    let cpu = unsafe {
                        core::slice::from_raw_parts(
                            (source + y as usize * software_stride as usize + column) as *const u8,
                            n,
                        )
                    };
                    ui.get(off..off + n) == Some(cpu)
                });
            }
            // Copy the software framebuffer into private RAM, never alias the
            // device's retained DMA range or use it as a Rust shared slice.
            if !reuse && !self.cache_desktop(&mut ui, rect) {
                return Err(backing_site(line!()));
            }
            let expanded = if sampled && split {
                Some(raster::expanded_digest(&ui).ok_or_else(|| backing_site(line!()))?)
            } else {
                None
            };
            let light = dawn_light_field(if motion { now } else { 0 }, colors);
            let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
            let prior_light = (!sampled && session.light.as_ref() == Some(&light))
                .then(|| session.pipeline.retained_light())
                .flatten();
            session.light = Some(light);
            let sources = [
                (light.as_slice(), light_geometry, 1u64),
                (ui.as_slice(), ui_geometry, 2u64),
            ]
            .map(|(pixels, geometry, layer)| CompositionSourceV1 {
                pixels,
                geometry,
                x: 0,
                y: 0,
                identity: if layer == 1 && prior_light.is_some() {
                    prior_light.unwrap().identity
                } else if layer == 2 && reuse {
                    retained_ui.unwrap().identity
                } else {
                    CompositionIdentityV1 {
                        owner_id: abi::klog2::ActorId::DisplayOS as u64,
                        window_id: layer,
                        surface_id: layer,
                        revision: u64::from(ordinal),
                        bgra_digest: sampled.then(|| {
                            if layer == 2
                                && let Some(digest) = expanded
                            {
                                return digest;
                            }
                            Sha256::digest(pixels).into()
                        }),
                    }
                },
            });
            let boot = if sampled {
                None
            } else {
                DAWN_BOOT_IMAGE
                    .lock()
                    .clone()
                    .or_else(|| ink.as_ref().map(|i| i.material.clone()))
            };
            let mut boot_box = None;
            let mut boot_draw = None;
            if let Some(boot) = boot.as_ref() {
                let w = boot.texture_width;
                let h = usize::try_from(boot.band_height).map_err(|_| Error::Geometry)?;
                let stride = self.fb_w as usize;
                let tex_h = self.fb_h.min(400) as usize;
                if w == 0
                    || w > stride
                    || h == 0
                    || h > tex_h
                    || w.checked_mul(h) != Some(boot.pixels.len())
                {
                    return Err(Error::Geometry);
                }
                if self
                    .dawn_boot_resident
                    .as_ref()
                    .is_none_or(|p| !alloc::sync::Arc::ptr_eq(p, &boot.pixels))
                {
                    let (iova, bytes) = self
                        .virgl_composition
                        .as_ref()
                        .and_then(|s| s.pipeline.boot_backing())
                        .ok_or_else(|| backing_site(line!()))?;
                    let offset = iova
                        .checked_sub(arena.dma_base)
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or_else(|| backing_site(line!()))?;
                    if offset
                        .checked_add(bytes as usize)
                        .is_none_or(|n| n > arena.layout.queue_offset())
                        || bytes as usize != stride * tex_h * 4
                        || !self.completed_response_is_success()
                    {
                        return Err(backing_site(line!()));
                    }
                    // The last accepted flush owns the table. No writes while the device reads it.
                    for (y, row) in boot.pixels.chunks_exact(w).enumerate() {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                row.as_ptr(),
                                ((arena.cpu_base + offset) as *mut u32).add(y * stride),
                                w,
                            );
                        }
                    }
                    fence(Ordering::Release);
                    boot_box = Some(TextureRegion {
                        x: 0,
                        y: 0,
                        width: w as u32,
                        height: h as u32,
                    });
                    self.dawn_boot_resident = Some(boot.pixels.clone());
                }
                let mut u = boot.uniforms;
                u[..4].copy_from_slice(&boot.shell.map(|v| v as f32));
                u[4..8].copy_from_slice(&[
                    1. / ui_w as f32,
                    1. / ui_h as f32,
                    1. / stride as f32,
                    1. / tex_h as f32,
                ]);
                u[8] = boot.band_y as f32;
                u[9] = boot.band_height as f32;
                boot_draw = Some(virgl_composition::BootDraw {
                    shell: boot.shell,
                    uniforms: u,
                });
            } else {
                self.dawn_boot_resident = None;
            }
            let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
            session
                .pipeline
                .set_boot(boot_draw.filter(|_| ink.is_none()), boot_box)?;
            session.pipeline.set_desktop_damage(
                (!reuse && !sampled && (rect.width != full.width || rect.height != full.height))
                    .then_some(virgl_composition::TextureRegion {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    }),
            )?;
            let layer = if !sampled && session.pipeline.grain_capacity() > 0 {
                DAWN_GRAINS.lock().clone()
            } else {
                None
            };
            let data = layer
                .as_ref()
                .map(|f| &f.data)
                .or_else(|| ink.as_ref().map(|f| &f.vertices));
            let upload = data.is_some_and(|buf| {
                self.dawn_resident_grains
                    .as_ref()
                    .is_none_or(|previous| !alloc::sync::Arc::ptr_eq(previous, buf))
            });
            let grain_draw = layer.as_ref().map(|frame| {
                let mut uniforms = [0u32; 20];
                let viewport = [
                    frame.time,
                    f32::from(frame.motion),
                    2. / ui_w as f32,
                    2. / ui_h as f32,
                ];
                uniforms[..4].copy_from_slice(&viewport.map(f32::to_bits));
                uniforms[4..8].copy_from_slice(&frame.shell.map(|v| (v as f32).to_bits()));
                for (dst, color) in uniforms[8..].chunks_exact_mut(4).zip(frame.palette) {
                    dst.copy_from_slice(&color.map(f32::to_bits));
                }
                virgl_composition::GrainDraw {
                    count: ((frame.data.len() - virgl_composition::GRAIN_QUAD_BYTES)
                        / virgl_composition::GRAIN_BYTES) as u32,
                    uniforms,
                }
            });
            let grain_draw = grain_draw.or_else(|| {
                ink.as_ref().map(|frame| {
                    let mut uniforms = [0u32; 20];
                    uniforms[..4].copy_from_slice(
                        &[
                            2. / ui_w as f32,
                            2. / ui_h as f32,
                            1. / self.fb_w as f32,
                            1. / self.fb_h.min(400) as f32,
                        ]
                        .map(f32::to_bits),
                    );
                    uniforms[4..8]
                        .copy_from_slice(&frame.material.shell.map(|v| (v as f32).to_bits()));
                    uniforms[8..12].copy_from_slice(&frame.hole.map(|v| (v as f32).to_bits()));
                    // Sample the scene at subpixel positions inside the logical UI.
                    uniforms[14] = if split { 1f32.to_bits() } else { 0 };
                    if let Some(clouds) = frame.clouds
                        && frame.world.is_some_and(|v| v.layer == 4)
                        && boot.as_ref().is_some_and(|image| {
                            image.texture_width == clouds.width()
                                && image.band_height == clouds.rows() as i32
                                && alloc::sync::Arc::ptr_eq(&image.pixels, &frame.material.pixels)
                        })
                    {
                        uniforms[16..20].copy_from_slice(&clouds.sampler(self.fb_w, self.fb_h));
                    }
                    virgl_composition::GrainDraw {
                        count: ((frame.vertices.len() - virgl_composition::GRAIN_QUAD_BYTES)
                            / virgl_composition::GRAIN_BYTES) as u32,
                        uniforms,
                    }
                })
            });
            session.pipeline.ink = ink.is_some();
            session.pipeline.passage = passage;
            let ink_audit =
                ink_needs_reference() && ink.as_ref().is_some_and(|i| i.reference.is_some());
            session.pipeline.audit_ink = ink_audit;
            session.pipeline.set_grain_draw(grain_draw, upload)?;
            session.pipeline.set_scene(
                ink.as_ref().and_then(|frame| frame.scene),
                ink.as_ref().and_then(|frame| frame.world),
            )?;
            self.dawn_resident_grains = data.cloned();
            let audit = cfg!(feature = "dawn-virgl-motion")
                && GRAIN_READBACK.lock().is_none()
                && layer.as_ref().is_some_and(|f| {
                    (session.audited_grain_effect != Some((f.motion, f.started_ms))
                        || ordinal.is_multiple_of(512))
                        && f.time >= if f.motion == 2 { 0.80 } else { 0.35 }
                });
            let apps = session
                .pipeline
                .windows()
                .iter()
                .filter(|q| q.id < CARRY_QUAD_IDS[0])
                .count();
            let window_sample = apps.min(2) as u8;
            // Select only an actually staged, on-screen wl_shm buffer. A front
            // quad covering its center defers the witness to an exposed frame.
            let mut surface_commits = [None; MAX_WINDOW_QUADS];
            let windows = session.pipeline.windows();
            for (i, win) in windows.iter().enumerate() {
                let Some(commit) = win.wayland_commit else {
                    continue;
                };
                if session
                    .published_surfaces
                    .iter()
                    .flatten()
                    .any(|s| s.same_configure(commit))
                {
                    continue;
                }
                let [x, y, w, h] = win.rect;
                let (cx, cy) = (x.saturating_add(w / 2), y.saturating_add(h / 2));
                if cx >= 0
                    && cy >= 0
                    && cx < ui_w as i32
                    && cy < ui_h as i32
                    && !windows[i + 1..].iter().any(|above| {
                        let [left, top, width, height] = above.rect;
                        cx >= left
                            && cx < left.saturating_add(width)
                            && cy >= top
                            && cy < top.saturating_add(height)
                    })
                {
                    surface_commits[i] = Some((win.id, commit));
                }
            }
            let surface_sample =
                !audit && layer.is_none() && surface_commits.iter().any(Option::is_some);
            if cfg!(any(
                feature = "dawn-virgl-shared",
                feature = "dawn-virgl-motion"
            )) && let Some(win) = windows.iter().find(|w| w.wayland_commit.is_some())
            {
                use core::sync::atomic::{AtomicU32, Ordering};
                static PROBE_FRAMES: AtomicU32 = AtomicU32::new(0);
                if PROBE_FRAMES.fetch_add(1, Ordering::Relaxed) < 8 {
                    crate::trace::klog2::emit_app_effect_observed(
                        u64::from(ordinal),
                        0x4457_0003,
                        u32::from(surface_sample),
                        u32::from(win.id),
                        u32::from(audit) | (u32::from(layer.is_some()) << 1),
                    );
                }
            }
            let cursor_sample_ready = !windows.iter().any(|q| q.id == SHARED_CURSOR_ID)
                || session.reference_keys[MAX_WINDOW_QUADS].is_some();
            let mut shared_slots = [None; MAX_WINDOW_QUADS];
            if !audit && layer.is_none() {
                for (index, win) in windows.iter().enumerate() {
                    let Some(view) = win.shared else { continue };
                    let Some(row) = session.shared_witnesses[view.slot] else {
                        continue;
                    };
                    let [x, y, w, h] = win.rect;
                    let visible_cursor = win.id == SHARED_CURSOR_ID
                        && x < ui_w as i32
                        && y < ui_h as i32
                        && x.saturating_add(w) > 0
                        && y.saturating_add(h) > 0;
                    let visible_window = surface_commits[index].is_some_and(|(_, c)| {
                        c.session == row.session
                            && c.surface == row.surface
                            && c.commit == row.commit
                            && c.client == row.client
                            && c.buffer == row.buffer
                    });
                    if visible_window || visible_cursor {
                        shared_slots[index] = Some(view.slot);
                    }
                }
            }
            let shared_sample = cfg!(any(
                feature = "dawn-virgl-motion",
                feature = "dawn-virgl-shared"
            )) && shared_slots.iter().any(Option::is_some);
            let cell_sample = session
                .pipeline
                .windows()
                .iter()
                .find(|q| q.id == TERMINAL_CELLS_ID)
                .map_or(0, |q| if q.cell_row_origin == 0 { 1 } else { 2 });
            // Count the periodic request even if grain readback owns
            // this frame. Only a completed comparison can discharge it.
            let window_check = session
                .comparisons
                .select(
                    ordinal,
                    window_sample,
                    cell_sample,
                    shared_sample || surface_sample,
                    passage,
                )
                .when_ready(audit, cursor_sample_ready);
            let cells_audit = window_check == WindowCheck::Cells;
            let window_audit = window_check != WindowCheck::None;
            // Reference pixels and Wayland presentation witnesses require a
            // 1:1 coordinate space. Never satisfy them with expanded pixels.
            if split
                && (audit
                    || ink_audit
                    || window_audit
                    || windows.iter().any(|w| w.wayland_commit.is_some()))
            {
                return Err(Error::Geometry);
            }
            session.pipeline.audit_windows = window_audit;
            session.pipeline.audit = audit;
            if PRESENT_ASYNC && !sampled && layer.is_none() && !window_audit && !ink_audit {
                session
                    .pipeline
                    .offer_idle_work(now, ui_runtime::last_input_ms_any());
            }
            let mut metric = layer.as_ref().map(|f| abi::klog2::KlogDawnGpuFrameV1 {
                generation: self.lifecycle_generation,
                ordinal: u64::from(ordinal),
                hz: framebuffer::hud_tsc_hz(),
                effect_start_ms: f.started_ms,
                upload_bytes: if upload { f.data.len() as u32 } else { 0 },
                instances: grain_draw.unwrap().count,
                kind: u32::from(f.motion),
                sampled: u32::from(audit),
                ..Default::default()
            });
            session.begin_frame(
                ordinal,
                sources.map(|s| SurfaceInput {
                    identity: s.identity,
                    x: 0,
                    y: 0,
                }),
                None,
            )?;
            projection = session
                .pipeline
                .active_projection()
                .map(|p| (p.layer, [p.camera[16], p.camera[34], p.camera[35]]));
            // Assign even for a non-sky draw to clear the previous projection.
            session.sky = SkyProjection::selected(projection, grain_draw);
            session.work = abi::klog2::KlogDawnFrameSubmissionV1 {
                generation: self.lifecycle_generation,
                ordinal: u64::from(ordinal),
                counter_hz: framebuffer::hud_tsc_hz(),
                scene_ticks: SCENE_WORK.load(Ordering::Relaxed),
                ..Default::default()
            };
            if !sampled && !audit && !window_audit && !ink_audit && PRESENT_ASYNC {
                if matches!(
                    self.virgl_composition.as_ref().unwrap().pipeline.phase(),
                    Phase::Staging(_)
                ) {
                    self.stage_composition(sources)?;
                }
                self.begin_composition_command()?;
                if let Some(m) = metric.as_mut() {
                    m.cpu_ticks = ui_runtime::rdtsc().saturating_sub(cpu_start);
                }
                self.dawn_flight = Some(DesktopFlight {
                    preparing: layer.as_ref().is_some_and(|f| f.preparing),
                    metric,
                    light,
                    submitted_ms: orchestrator::monotonic_ms(),
                });
                return Ok(());
            }
            let mut comparison = None;
            let mut grain_result = None;
            let mut surface_pixels = None;
            let mut window_reference: Option<WindowReference> = None;
            let mut margin = None;
            for _ in 0..virgl_composition::FLIGHT_STEPS {
                match self.virgl_composition.as_ref().unwrap().pipeline.phase() {
                    Phase::Staging(_) => self.stage_composition(sources)?,
                    Phase::SceneInit(_)
                    | Phase::WorldInit(_)
                    | Phase::WorldTransfer(_)
                    | Phase::WorldCopy(_)
                    | Phase::Shader { kind: 10.., .. }
                    | Phase::BootTransfer
                    | Phase::WindowTransfer
                    | Phase::WindowDraw(_)
                    | Phase::Frame(_)
                    | Phase::GrainTransfer
                    | Phase::DesktopDraw => self.run_composition_command()?,
                    Phase::AuditRead(_) | Phase::AuditDraw => self.run_composition_command()?,
                    Phase::InkRead => self.run_composition_command()?,
                    Phase::InkPixels => {
                        let frame = ink.as_ref().ok_or(Error::Order)?;
                        let expected = frame.reference.as_ref().ok_or(Error::Order)?;
                        let [x, y, w, h] = frame.material.shell;
                        let mut composed = ui.clone();
                        if w <= 0 || h <= 0 || expected.len() != w as usize * h as usize {
                            return Err(Error::Geometry);
                        }
                        for row in 0..h {
                            for col in 0..w {
                                let px = x + col;
                                let py = y + row;
                                let [left, top, right, bottom] = frame.hole;
                                if (col >= left && col < right && row >= top && row < bottom)
                                    || px < 0
                                    || py < 0
                                    || px >= self.fb_w as i32
                                    || py >= self.fb_h as i32
                                {
                                    continue;
                                }
                                let off = py as usize * self.fb_pitch as usize + px as usize * 4;
                                composed[off..off + 4].copy_from_slice(
                                    &expected[(row * w + col) as usize].to_le_bytes(),
                                );
                            }
                        }
                        self.compare_desktop_sources(
                            abi::klog2::KlogEventId::DawnInkComparison,
                            ordinal,
                            &composed,
                            &light,
                            colors.is_none(),
                            Some(frame),
                        )?;
                        INK_AUDITED.store(self.lifecycle_generation, Ordering::Release);
                        self.virgl_composition
                            .as_mut()
                            .unwrap()
                            .pipeline
                            .compared_ink()?;
                    }
                    Phase::WindowRead(_) => self.run_composition_command()?,
                    Phase::WindowPixels(result) => {
                        if result {
                            let (base, image, mask, scene) =
                                window_reference.take().ok_or(Error::Order)?;
                            let event = if cells_audit {
                                abi::klog2::KlogEventId::DawnCellsComparison
                            } else {
                                abi::klog2::KlogEventId::DawnWindowComparison
                            };
                            let pixels = self.compare_dawn_layer(
                                event,
                                ordinal,
                                (base, image),
                                scene,
                                Some(&mask),
                            )?;
                            let session = self.virgl_composition.as_mut().unwrap();
                            if surface_sample || shared_sample {
                                surface_pixels = Some(pixels);
                            }
                            session
                                .comparisons
                                .compared(window_check, window_sample, cell_sample);
                        } else {
                            window_reference = Some(self.reference_desktop_windows()?);
                        }
                        self.virgl_composition
                            .as_mut()
                            .unwrap()
                            .pipeline
                            .compared_windows(result)?;
                    }
                    Phase::AuditPixels(result) => {
                        let frame = layer.as_ref().ok_or(Error::Order)?;
                        if !result {
                            comparison = Some(self.read_finished_pixels()?);
                        } else {
                            let readback = self
                                .virgl_composition
                                .as_ref()
                                .and_then(|s| s.pipeline.frame_facts())
                                .and_then(|f| f.readback)
                                .ok_or(Error::Order)?;
                            grain_result = Some(GrainReadback {
                                generation: self.lifecycle_generation,
                                ordinal,
                                width: self.fb_w,
                                height: self.fb_h,
                                readback: readback.fence_id,
                                layer: frame.clone(),
                                base: comparison.take().ok_or(Error::Order)?,
                                actual: self.read_finished_pixels()?,
                            });
                        }
                        self.virgl_composition
                            .as_mut()
                            .unwrap()
                            .pipeline
                            .compared(result)?;
                    }
                    Phase::Pixels => {
                        let digests = self
                            .composition_pixel_digests()
                            .ok_or_else(|| backing_site(line!()))?;
                        if cfg!(feature = "dawn-virgl-motion") && sampled {
                            self.compare_desktop_sources(
                                abi::klog2::KlogEventId::DawnDesktopComparison,
                                ordinal,
                                &ui,
                                &light,
                                colors.is_none(),
                                None,
                            )?;
                        }
                        if let Some(size) =
                            libos_common::display_size::DisplaySize::new(self.fb_w, self.fb_h)
                                .filter(|size| size.has_dawn_margin())
                        {
                            // Only read while the GPU readback fence owns a completed terminal.
                            let image = unsafe {
                                core::slice::from_raw_parts(self.fb_base_uva as *const u8, len)
                            };
                            let mut hash = Sha256::new();
                            for i in size.dawn_margin_offsets(self.fb_pitch as usize, 4) {
                                hash.update([image[i + 2], image[i + 1], image[i]]);
                            }
                            margin = Some(<[u8; 32]>::from(hash.finalize()));
                        }
                        self.virgl_composition
                            .as_mut()
                            .unwrap()
                            .pipeline
                            .retain_readback(self.lifecycle_generation, ordinal, digests)?;
                    }
                    Phase::Ready => {
                        let facts = self
                            .virgl_composition
                            .as_ref()
                            .unwrap()
                            .pipeline
                            .frame_facts()
                            .ok_or(Error::Order)?;
                        if let Some(margin) = margin {
                            crate::trace::klog2::emit_dawn_composite_frame(
                                self.lifecycle_generation,
                                &facts,
                                margin,
                            );
                        }
                        // The first frame of an output made for another
                        // display size: the scanout takes it now.
                        self.finish_output_handover()?;
                        if ordinal >= 3 {
                            DAWN_READY_OWNER.store(self.lifecycle_generation, Ordering::Release);
                        }
                        if ordinal >= 3
                            && self
                                .virgl_composition
                                .as_ref()
                                .is_some_and(|s| s.pipeline.grain_capacity() > 0)
                        {
                            if self
                                .virgl_composition
                                .as_ref()
                                .is_some_and(|s| s.pipeline.boot_backing().is_some())
                            {
                                BOOT_CAPACITY.store(
                                    (u64::from(self.fb_w) << 32) | u64::from(self.fb_h.min(400)),
                                    Ordering::Release,
                                );
                            }
                            DAWN_GRAIN_OWNER.store(self.lifecycle_generation, Ordering::Release);
                        }
                        if let Some(pixels) = surface_pixels.take() {
                            let flush = facts.flush.ok_or(Error::Order)?.fence_id;
                            if flush <= pixels.readback_fence {
                                return Err(Error::Order);
                            }
                            let session = self.virgl_composition.as_mut().unwrap();
                            for slot in shared_slots.into_iter().flatten() {
                                if let Some(mut row) = session.shared_witnesses[slot] {
                                    row.ordinal = pixels.ordinal;
                                    row.readback = pixels.readback_fence;
                                    row.flush = flush;
                                    row.digest = pixels.gpu;
                                    if row.detach < row.readback
                                        && crate::trace::klog2::emit_dawn_shared_page(&row)
                                    {
                                        session.shared_witnesses[slot] = None;
                                    }
                                }
                            }
                            for (window, source) in surface_commits.iter().flatten().copied() {
                                let witnessed = crate::trace::klog2::emit_dawn_surface_scanout(
                                    &abi::klog2::KlogDawnSurfaceScanoutV1 {
                                        source,
                                        generation: pixels.generation,
                                        ordinal: pixels.ordinal,
                                        readback: pixels.readback_fence,
                                        flush,
                                        window: u32::from(window),
                                        width: self.fb_w,
                                        height: self.fb_h,
                                        digest: pixels.gpu,
                                    },
                                );
                                if witnessed {
                                    let slots = &mut session.published_surfaces;
                                    let slot = slots
                                        .iter()
                                        .position(|s| {
                                            s.is_none_or(|c| {
                                                c.window_generation == source.window_generation
                                            })
                                        })
                                        .unwrap_or(ordinal as usize % slots.len());
                                    slots[slot] = Some(source);
                                }
                            }
                        }
                        if let Some(job) = grain_result.take() {
                            if facts.flush.is_none() {
                                return Err(Error::Order);
                            }
                            self.virgl_composition
                                .as_mut()
                                .unwrap()
                                .audited_grain_effect =
                                Some((job.layer.motion, job.layer.started_ms));
                            *GRAIN_READBACK.lock() = Some(job);
                        }
                        if let Some(mut metric) = metric.take() {
                            metric.fence = facts.flush.ok_or(Error::Order)?.fence_id;
                            metric.completed = ui_runtime::rdtsc();
                            metric.cpu_ticks = metric.completed.saturating_sub(cpu_start);
                            record_particle_completion(
                                &metric,
                                layer.as_ref().is_some_and(|f| f.preparing),
                            );
                        }
                        self.record_dawn_submission();
                        COMPLETED_VIRGL_FLUSHES.fetch_add(1, Ordering::Release);
                        LAST_DESKTOP_PRESENT_MS.store(now, Ordering::Relaxed);
                        return Ok(());
                    }
                    _ => return Err(Error::Order),
                }
            }
            Err(Error::Order)
        })();
        self.dawn_ui_pixels = ui;
        if result.is_ok() && drawn != 0 {
            *DRAW_SUBMISSION.lock() = Some(SubmittedDraw {
                id: (self.lifecycle_generation, u64::from(ordinal)),
                projection,
            });
        }
        result
    }
}

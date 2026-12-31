// The existing GPU lifecycle owns this adapter, its queue and its DMA prefix.
// Callers supply already-owned immutable source snapshots. Identity values are
// bindings, never source/window authorization or GTK lookups in the driver.
pub(crate) use virgl_composition::{
    FrameFacts as CompositionFrameFactsV1, SurfaceGeometry as CompositionGeometryV1,
    SurfaceIdentity as CompositionIdentityV1,
};

#[derive(Clone, Copy)]
pub(crate) struct CompositionSourceV1<'a> {
    pub pixels: &'a [u8],
    pub geometry: CompositionGeometryV1,
    pub identity: CompositionIdentityV1,
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionCommandReceiptV1 {
    pub queue: libos_common::input_target_window::FrameCompletionV1,
    pub context_id: u32,
    pub request_bytes: u32,
    /// SHA256 of the entire actual descriptor request, including the virtio
    /// header and embedded VirGL command bytes. Not a reconstructed packet.
    pub request_digest: [u8; 32],
}
pub(crate) const COMPOSITION_REQUESTS_DOMAIN_V1: &[u8] = b"Kagiroi.Virgl.FrameRequests\0";
pub(crate) const COMPOSITION_REQUESTS_VERSION_V1: u32 = 1;
pub(crate) const COMPOSITION_FRAME_COMMANDS_V1: usize = 13;

// The feature selects a fixed constructor once; no runtime count/set/reset.
fn configured_composition_mode_v1() -> virgl_composition::ObservationMode {
    if cfg!(feature = "mac-graphics-interaction12") {
        virgl_composition::ObservationMode::Interaction12
    } else {
        virgl_composition::ObservationMode::Baseline3
    }
}
fn composition_frame_limit_v1(mode: virgl_composition::ObservationMode) -> u32 {
    match mode {
        virgl_composition::ObservationMode::Baseline3 => virgl_composition::MAX_FRAMES,
        virgl_composition::ObservationMode::Interaction12 => 12,
        virgl_composition::ObservationMode::DawnDesktop => 0,
    }
}
fn composition_pipeline_v1(
    mode: virgl_composition::ObservationMode,
    config: virgl_composition::Config,
    features: u64,
    caps: &[u8],
    queue_offset: usize,
) -> Result<virgl_composition::Composition, virgl_composition::Error> {
    match mode {
        virgl_composition::ObservationMode::DawnDesktop => {
            virgl_composition::Composition::dawn_desktop(config, features, caps, queue_offset)
        }
        virgl_composition::ObservationMode::Baseline3 => {
            virgl_composition::Composition::new(config, features, caps)
        }
        virgl_composition::ObservationMode::Interaction12 => {
            virgl_composition::Composition::begin_interaction12(config, features, caps)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionRequestPacketV1 {
    pub bytes: [u8; virgl_composition::COMMAND_BYTES],
    pub len: u32,
}
pub(crate) fn composition_requests_digest_v1(
    generation: u64,
    ordinal: u32,
    packets: &[CompositionRequestPacketV1; COMPOSITION_FRAME_COMMANDS_V1],
) -> Option<[u8; 32]> {
    composition_requests_digest_for_mode_v1(
        virgl_composition::ObservationMode::Baseline3,
        generation,
        ordinal,
        packets,
    )
}
fn composition_requests_digest_for_mode_v1(
    mode: virgl_composition::ObservationMode,
    generation: u64,
    ordinal: u32,
    packets: &[CompositionRequestPacketV1; COMPOSITION_FRAME_COMMANDS_V1],
) -> Option<[u8; 32]> {
    if generation == 0 || !(1..=composition_frame_limit_v1(mode)).contains(&ordinal) {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update((COMPOSITION_REQUESTS_DOMAIN_V1.len() as u32).to_le_bytes());
    hash.update(COMPOSITION_REQUESTS_DOMAIN_V1);
    hash.update(COMPOSITION_REQUESTS_VERSION_V1.to_le_bytes());
    hash.update(generation.to_le_bytes());
    hash.update(ordinal.to_le_bytes());
    hash.update((COMPOSITION_FRAME_COMMANDS_V1 as u32).to_le_bytes());
    for (index, packet) in packets.iter().enumerate() {
        if !(24..=virgl_composition::COMMAND_BYTES as u32).contains(&packet.len) {
            return None;
        }
        hash.update((index as u32).to_le_bytes());
        hash.update(packet.len.to_le_bytes());
        hash.update(&packet.bytes[..packet.len as usize]);
    }
    Some(hash.finalize().into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionHeldReceiptV1 {
    pub lifecycle_generation: u64,
    pub context_id: u32,
    pub output_resource: u32,
    pub source_resources: [u32; 2],
    pub vertex_resource: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub backing_iova: u64,
    pub sources: [CompositionGeometryV1; 2],
    pub facts: CompositionFrameFactsV1,
    pub commands: [Option<CompositionCommandReceiptV1>; 13],
    pub ordered_requests_digest: [u8; 32],
    /// Kind2 physical-counter milliseconds supplied only by the interaction
    /// caller, sampled after accepting the actual RESOURCE_FLUSH completion.
    /// None remains missing; readback/retention/poll never fills it in.
    pub accepted_flush_clock_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionAckReceiptV1 {
    pub held: CompositionHeldReceiptV1,
    pub record_digest: abi::proof::Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionClosedReceiptV1 {
    pub observation_mode: virgl_composition::ObservationMode,
    pub lifecycle_generation: u64,
    pub context_id: u32,
    pub output_resource: u32,
    pub completed_frames: u32,
    pub last_ack: Option<CompositionAckReceiptV1>,
    pub cleanup_terminal: CompositionCommandReceiptV1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionPhysicalClosedReceiptV1 {
    pub composition: CompositionClosedReceiptV1,
    pub physical: libos_common::input_target_window::GpuClosedV1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositionFrameDomainV1 {
    pub framebuffer_pfn: u64,
    pub arena_pages: u64,
    pub scanout_id: u32,
    pub actual_hardware_domain: u32,
    pub dma: abi::endpoint_dma::Observation,
    pub irq: abi::pci_irq::LineObservation,
    pub configuration: Option<libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1>,
}

/// A comparison reads full-strength windows and their real background.
/// A passage has a different blend order. Preserve each periodic request
/// until a comparable frame succeeds, even if the trip is reversed.
#[derive(Default)]
struct WindowComparisons {
    windows: u8,
    cells: u8,
    periodic: [u32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WindowCheck {
    None,
    Windows,
    Cells,
}

impl WindowCheck {
    fn when_ready(self, grain: bool, cursor_ready: bool) -> Self {
        if self != Self::None && !cursor_ready {
            CURSOR_REFERENCE_REQUESTED.store(true, core::sync::atomic::Ordering::Release);
        }
        if grain || !cursor_ready {
            Self::None
        } else {
            self
        }
    }
}

impl WindowComparisons {
    fn select(
        &mut self,
        ordinal: u32,
        windows: u8,
        cells: u8,
        reference: bool,
        passage: bool,
    ) -> WindowCheck {
        let motion = cfg!(feature = "dawn-virgl-motion");
        if motion && windows > 0 && ordinal.is_multiple_of(512) {
            let due = &mut self.periodic[usize::from(windows - 1)];
            *due = due.saturating_add(1);
        }
        if passage && (windows > 0 || cells > 0) {
            return WindowCheck::None;
        }
        if reference
            || motion
                && (windows > self.windows
                    || self.periodic[..usize::from(windows)].iter().any(|n| *n > 0))
        {
            WindowCheck::Windows
        } else if motion && cells > self.cells {
            WindowCheck::Cells
        } else {
            WindowCheck::None
        }
    }

    // Only a request that already existed when the sample was taken can
    // be discharged by that sample. Later frames can enqueue more work.
    fn due(&self, windows: u8) -> Option<usize> {
        self.periodic[..usize::from(windows)]
            .iter()
            .rposition(|n| *n > 0)
    }

    fn compared(&mut self, check: WindowCheck, windows: u8, cells: u8, due: Option<usize>) {
        match check {
            WindowCheck::Windows => {
                self.windows = self.windows.max(windows);
                if let Some(index) = due {
                    self.periodic[index] -= 1;
                }
            }
            WindowCheck::Cells => self.cells = cells,
            WindowCheck::None => {}
        }
    }
}

// Remains in the runtime even in Ready/Held/Unknown; a dropped public receipt
// cannot release staging. On physical close/quarantine it moves with custody.
struct GpuCompositionSessionV1 {
    published_surfaces:
        [Option<abi::klog2::DawnSurfaceCommit>; virgl_composition::MAX_WINDOW_QUADS],
    work: abi::klog2::KlogDawnFrameSubmissionV1,
    sky: Option<SkyProjection>,
    shared_detached: Option<u64>,
    shared_witnesses:
        [Option<abi::klog2::DawnSharedPageScanout>; virgl_composition::MAX_WINDOW_QUADS + 1],
    audited_grain_effect: Option<(u8, u64)>,
    reference_keys: [Option<(abi::klog2::DawnSurfaceCommit, TextureRegion)>;
        virgl_composition::MAX_WINDOW_QUADS + 1],
    shared_reference: [alloc::vec::Vec<u32>; virgl_composition::MAX_WINDOW_QUADS + 1],
    window_audit: Option<alloc::boxed::Box<WindowAudit>>,
    // Hash bytes from each completed staging copy in native scanline order.
    ui_staging_digest: Sha256,
    comparisons: WindowComparisons,
    light: Option<[u8; 1024]>,
    pipeline: virgl_composition::Composition,
    last_terminal: Option<CompositionCommandReceiptV1>,
    commands: [Option<CompositionCommandReceiptV1>; 13],
    requests: [Option<CompositionRequestPacketV1>; COMPOSITION_FRAME_COMMANDS_V1],
    held: Option<CompositionHeldReceiptV1>,
    record_digest: Option<abi::proof::Digest256>,
    last_ack: Option<CompositionAckReceiptV1>,
    flush_clock: Option<fn() -> Option<u64>>,
    accepted_flush_clock_ms: Option<u64>,
}
impl GpuCompositionSessionV1 {
    fn new(pipeline: virgl_composition::Composition) -> Self {
        Self {
            published_surfaces: [None; virgl_composition::MAX_WINDOW_QUADS],
            work: Default::default(),
            sky: None,
            shared_detached: None,
            shared_witnesses: [None; virgl_composition::MAX_WINDOW_QUADS + 1],
            audited_grain_effect: None,
            reference_keys: [None; virgl_composition::MAX_WINDOW_QUADS + 1],
            shared_reference: core::array::from_fn(|_| alloc::vec::Vec::new()),
            window_audit: None,
            ui_staging_digest: Sha256::new(),
            comparisons: WindowComparisons::default(),
            light: None,
            pipeline,
            last_terminal: None,
            commands: [None; 13],
            requests: [None; COMPOSITION_FRAME_COMMANDS_V1],
            held: None,
            record_digest: None,
            last_ack: None,
            flush_clock: None,
            accepted_flush_clock_ms: None,
        }
    }
    fn blocks_legacy(&self) -> bool {
        self.pipeline.phase() != virgl_composition::Phase::Closed
    }
    fn invalidate(&mut self, error: virgl_composition::Error) {
        self.pipeline.invalidate(error);
    }
    fn begin_frame(
        &mut self,
        ordinal: u32,
        inputs: [virgl_composition::SurfaceInput; 2],
        clock: Option<fn() -> Option<u64>>,
    ) -> Result<(), virgl_composition::Error> {
        if clock.is_some()
            && self.pipeline.observation_mode() != virgl_composition::ObservationMode::Interaction12
        {
            self.invalidate(virgl_composition::Error::Order);
            return Err(virgl_composition::Error::Order);
        }
        self.pipeline.begin_frame(ordinal, inputs)?;
        self.commands = [None; 13];
        self.requests = [None; COMPOSITION_FRAME_COMMANDS_V1];
        self.flush_clock = clock;
        self.accepted_flush_clock_ms = None;
        Ok(())
    }
    fn retain_held(&mut self) -> Result<CompositionHeldReceiptV1, virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        if self.pipeline.phase() != Phase::Held
            || self.held.is_some()
            || self.commands.iter().any(Option::is_none)
            || self.requests.iter().any(Option::is_none)
        {
            self.invalidate(Error::Order);
            return Err(Error::Order);
        }
        let c = self.pipeline.config();
        let packets = self.requests.map(Option::unwrap);
        let facts = self.pipeline.frame_facts().ok_or(Error::Order)?;
        let ordered_requests_digest = composition_requests_digest_for_mode_v1(
            self.pipeline.observation_mode(),
            c.lifecycle_generation,
            facts.ordinal,
            &packets,
        )
        .ok_or(Error::Request)?;
        let held = CompositionHeldReceiptV1 {
            lifecycle_generation: c.lifecycle_generation,
            context_id: c.context_id,
            output_resource: c.output_resource,
            source_resources: c.source_resources,
            vertex_resource: c.vertex_resource,
            width: c.output_width,
            height: c.output_height,
            stride_bytes: c.output_stride,
            backing_iova: c.backing_iova,
            sources: c.sources,
            facts,
            commands: self.commands,
            ordered_requests_digest,
            accepted_flush_clock_ms: self.accepted_flush_clock_ms,
        };
        self.held = Some(held);
        Ok(held)
    }
    fn bind_record(
        &mut self,
        held: CompositionHeldReceiptV1,
        digest: abi::proof::Digest256,
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        if self.pipeline.phase() != Phase::Held
            || self.held != Some(held)
            || self.record_digest.is_some()
            || digest.0 == [0; 32]
        {
            self.invalidate(Error::Digest);
            return Err(Error::Digest);
        }
        self.record_digest = Some(digest);
        Ok(())
    }
    fn ack(
        &mut self,
        held: CompositionHeldReceiptV1,
        digest: abi::proof::Digest256,
    ) -> Result<CompositionAckReceiptV1, virgl_composition::Error> {
        use virgl_composition::Error;
        if self.held != Some(held) || self.record_digest != Some(digest) {
            self.invalidate(Error::Digest);
            return Err(Error::Digest);
        }
        let pixels = held.facts.pixels.ok_or(Error::Digest)?;
        self.pipeline
            .ack_frame(held.lifecycle_generation, held.facts.ordinal, pixels.rgb)?;
        let ack = CompositionAckReceiptV1 {
            held,
            record_digest: digest,
        };
        self.last_ack = Some(ack);
        self.held = None;
        self.record_digest = None;
        Ok(ack)
    }
    fn closed_receipt(&self) -> Option<CompositionClosedReceiptV1> {
        if self.pipeline.phase() != virgl_composition::Phase::Closed {
            return None;
        }
        let c = self.pipeline.config();
        Some(CompositionClosedReceiptV1 {
            observation_mode: self.pipeline.observation_mode(),
            lifecycle_generation: c.lifecycle_generation,
            context_id: c.context_id,
            output_resource: c.output_resource,
            completed_frames: self.last_ack.map_or(0, |a| a.held.facts.ordinal),
            last_ack: self.last_ack,
            cleanup_terminal: self.last_terminal?,
        })
    }
}

// A small union of the two fixed command owners, not an opcode-only permit.
enum OwnedVirglCommandV1 {
    Clear(virgl::Command),
    Composition(virgl_composition::Command),
}
impl OwnedVirglCommandV1 {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Clear(c) => c.bytes(),
            Self::Composition(c) => c.bytes(),
        }
    }
    fn binding(&self) -> (u64, u64, usize) {
        match self {
            Self::Clear(c) => (c.lifecycle_generation, c.fence_id, c.response_bytes),
            Self::Composition(c) => (c.lifecycle_generation, c.fence_id, c.response_bytes),
        }
    }
}

fn disjoint_composition_source_v1(
    source: CompositionSourceV1<'_>,
    geometry: CompositionGeometryV1,
    arena: GpuBackingViewV1,
) -> bool {
    if source.geometry != geometry {
        return false;
    }
    if geometry.width == 0
        || geometry.height == 0
        || geometry.stride == 0
        || geometry.stride % 4 != 0
        || geometry
            .width
            .checked_mul(4)
            .is_none_or(|n| n > geometry.stride)
    {
        return false;
    }
    let Some(bytes) = geometry
        .stride
        .checked_mul(geometry.height)
        .map(|n| n as usize)
    else {
        return false;
    };
    let start = source.pixels.as_ptr() as usize;
    let Some(end) = start.checked_add(bytes) else {
        return false;
    };
    let Some(arena_end) = arena
        .layout
        .total_pages()
        .checked_mul(4096)
        .and_then(|n| arena.cpu_base.checked_add(n))
    else {
        return false;
    };
    if bytes == 0
        || source.pixels.len() != bytes
        || start < arena_end && arena.cpu_base < end
        || Some(<[u8; 32]>::from(Sha256::digest(source.pixels))) != source.identity.bgra_digest
    {
        return false;
    }
    // Fixed texture input is canonical premultiplied BGRA. Opaque sources use
    // A=255. Never reinterpret GTK ARGB as opaque or normalize its alpha here.
    for row in source.pixels.chunks_exact(geometry.stride as usize) {
        for p in row[..geometry.width as usize * 4].chunks_exact(4) {
            if p[..3].iter().any(|v| *v > p[3]) {
                return false;
            }
        }
    }
    true
}

impl GpuRuntime {
    fn begin_observation_before(&self) -> libos_common::mac_graphics_begin_observation::RuntimeV1 {
        use libos_common::mac_graphics_begin_observation::{GUARDS, RuntimeV1};
        let guards = [
            GPU_HEALTHY.load(Ordering::Acquire),
            self.virgl_composition.is_none(),
            self.render_path == GpuRenderPathV1::VirglClearRequired,
            self.virgl_clear
                .as_ref()
                .is_some_and(|s| s.phase() == virgl::Phase::Closed),
            self.virgl_clear_receipt.is_some_and(|r| {
                r.lifecycle_generation == self.lifecycle_generation
                    && r.context_id == 1
                    && r.resource_id == 2
            }),
            self.scanout_is_framebuffer(),
            self.scanout_set,
            self.lifecycle_custody
                .as_ref()
                .is_some_and(GpuLifecycleCustodyV1::is_runtime_owned),
            self.present_async_pending.is_none(),
        ];
        RuntimeV1 {
            generation: self.lifecycle_generation,
            features: self.negotiated_features,
            fence_before: self.controlq_next_fence_id,
            guards_observed: GUARDS,
            guards_satisfied: guards
                .iter()
                .enumerate()
                .fold(0, |m, (i, v)| m | (u32::from(*v) << i)),
            output: [self.fb_w, self.fb_h, self.fb_pitch, self.fb_bytes],
            backing_iova: self.fb_base_phys,
            caps: self.virgl_caps_v1,
            pipeline_after: None,
            command: None,
        }
    }
    fn begin_observation_after(
        &self,
        mut before: libos_common::mac_graphics_begin_observation::RuntimeV1,
    ) -> libos_common::mac_graphics_begin_observation::RuntimeV1 {
        use libos_common::mac_graphics_begin_observation::CommandV1;
        use virgl_composition::{Phase, StagingKind};
        before.pipeline_after = self
            .virgl_composition
            .as_ref()
            .map(|s| match s.pipeline.phase() {
                Phase::Bootstrap(n) => (1, u32::from(n), 0),
                Phase::Shader { kind, offset } => (2, u32::from(kind), offset as u64),
                Phase::Ready => (3, 0, 0),
                Phase::Staging(StagingKind::Source(n)) => (4, u32::from(n), 0),
                Phase::Staging(StagingKind::Vertices) => (5, 0, 0),
                Phase::Frame(n) => (6, u32::from(n), 0),
                Phase::DesktopDraw => (12, 0, 0),
                Phase::AuditDraw => (17, 0, 0),
                Phase::AuditRead(v) => (18, u32::from(v), 0),
                Phase::AuditPixels(v) => (19, u32::from(v), 0),
                Phase::Staging(StagingKind::Grains) => (13, 0, 0),
                Phase::GrainTransfer => (14, 0, 0),
                Phase::BootInit(n) => (24, u32::from(n), 0),
                Phase::BootTransfer => (25, 0, 0),
                Phase::BootCleanup(n) => (28, u32::from(n), 0),
                Phase::WindowInit(n) => (20, u32::from(n), 0),
                Phase::InkRead => (31, 0, 0),
                Phase::InkPixels => (32, 0, 0),
                Phase::WindowRead(done) => (29, u32::from(done), 0),
                Phase::WindowPixels(done) => (30, u32::from(done), 0),
                Phase::WindowTransfer => (21, 0, 0),
                Phase::SharedUpload(n) => (31, u32::from(n), 0),
                Phase::WindowDraw(n) => (22, u32::from(n), 0),
                Phase::WindowCleanup(n) => (23, u32::from(n), 0),
                Phase::GrainInit(n) => (15, u32::from(n), 0),
                Phase::GrainCleanup(n) => (16, u32::from(n), 0),
                Phase::Pixels => (7, 0, 0),
                Phase::Held => (8, 0, 0),
                Phase::Handover(n) => (33, u32::from(n), 0),
                Phase::DisplayInfo => (34, 0, 0),
                Phase::Picture => (43, 0, 0),
                Phase::SceneInit(n) => (35, u32::from(n), 0),
                Phase::SceneCleanup(n) => (36, u32::from(n), 0),
                Phase::WorldInit(n) => (37, u32::from(n), 0),
                Phase::Staging(StagingKind::World(n)) => (38, u32::from(n), 0),
                Phase::WorldTransfer(n) => (39, u32::from(n), 0),
                Phase::WorldCopy(n) => (40, u32::from(n), 0),
                Phase::WorldCleanup(n) => (42, u32::from(n), 0),
                Phase::Cleanup(n) => (9, u32::from(n), 0),
                Phase::Closed => (10, 0, 0),
                Phase::Unknown => (11, 0, 0),
            });
        if let Some(t) = self.controlq_state.transaction()
            && t.submission.lifecycle_generation == before.generation
            && t.submission.fence_id > before.fence_before
        {
            let queue_state = match &self.controlq_state {
                GpuControlqStateV1::Idle => 0,
                GpuControlqStateV1::Prepared(_) => 1,
                GpuControlqStateV1::AvailPublished(_) => 2,
                GpuControlqStateV1::NotifySubmitted(_) => 3,
                GpuControlqStateV1::UsedObservedAwaitingTerminal(_) => 4,
                GpuControlqStateV1::Completed { .. } => 5,
                GpuControlqStateV1::Indeterminate { .. } => 6,
                GpuControlqStateV1::Invalidated { .. } => 7,
            };
            let response_type = match &self.controlq_state {
                GpuControlqStateV1::Completed { response_type, .. } => Some(*response_type),
                _ => t.used_receipt.as_ref().map(|r| r.response_type),
            };
            let request = if self.req_uva.is_null() || self.desc_uva.is_null() {
                None
            } else {
                fence(Ordering::Acquire);
                let d = unsafe { ptr::read_volatile(self.desc_uva) };
                let len = d.len;
                if d.addr == self.req_phys
                    && (core::mem::size_of::<VirtioGpuCtrlHdr>() as u32..=128).contains(&len)
                {
                    let mut bytes = [0; 128];
                    for (i, b) in bytes[..len as usize].iter_mut().enumerate() {
                        *b = unsafe { ptr::read_volatile(self.req_uva.add(i)) };
                    }
                    begin_request_matches_submission(&bytes[..len as usize], &t.submission)
                        .then_some((bytes, len as u16))
                } else {
                    None
                }
            };
            before.command = Some(CommandV1 {
                generation: t.submission.lifecycle_generation,
                fence: t.submission.fence_id,
                opcode: t.submission.request_type,
                queue_state,
                expected_used: t.submission.expected_used_idx,
                observed_used: t.used_receipt.as_ref().map(|r| r.used_idx),
                response_type,
                request,
            });
        }
        before
    }
    fn composition_blocks_legacy(&self) -> bool {
        self.virgl_composition
            .as_ref()
            .is_some_and(GpuCompositionSessionV1::blocks_legacy)
    }
    fn owned_virgl_command(&self) -> Option<OwnedVirglCommandV1> {
        if self.composition_blocks_legacy() {
            let s = self.virgl_composition.as_ref()?;
            if s.pipeline.phase() == virgl_composition::Phase::Unknown {
                return None;
            }
            return s.pipeline.pending().map(OwnedVirglCommandV1::Composition);
        }
        self.virgl_clear
            .as_ref()
            .and_then(virgl::ClearReadback::pending)
            .map(OwnedVirglCommandV1::Clear)
    }
    fn composition_error<T>(
        &mut self,
        error: virgl_composition::Error,
    ) -> Result<T, virgl_composition::Error> {
        if let Some(s) = self.virgl_composition.as_mut() {
            s.invalidate(error);
        }
        Err(error)
    }
    fn composition_backing(&self) -> Option<GpuBackingViewV1> {
        self.backing
    }
    fn start_composition(
        &mut self,
        sources: [CompositionGeometryV1; 2],
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Config, Error, Phase};
        let dawn = self.render_path == GpuRenderPathV1::DawnBackdrop;
        let initial_receipt = if dawn {
            self.dawn_backdrop
                .as_ref()
                .is_some_and(|r| r.generation == self.lifecycle_generation)
        } else {
            self.render_path == GpuRenderPathV1::VirglClearRequired
                && self.virgl_clear_receipt.is_some_and(|r| {
                    r.lifecycle_generation == self.lifecycle_generation
                        && r.context_id == 1
                        && r.resource_id == 2
                })
        };
        if self.virgl_composition.is_some()
            || !initial_receipt
            || !self
                .virgl_clear
                .as_ref()
                .is_some_and(|s| s.phase() == virgl::Phase::Closed)
            || !(self.scanout_is_framebuffer() || dawn && self.output_handover_pending())
            || !self.scanout_set
            || !self
                .lifecycle_custody
                .as_ref()
                .is_some_and(GpuLifecycleCustodyV1::is_runtime_owned)
        {
            return Err(Error::Order);
        }
        let arena = self
            .composition_backing()
            .ok_or_else(|| backing_site(line!()))?;
        let caps = self.virgl_caps_v1.as_ref().ok_or(Error::Capset)?;
        // The fixed pipeline has one tight visible/resource geometry. Keep its
        // contract fail-closed if a future scanout introduces row padding.
        let pipeline = composition_pipeline_v1(
            if dawn {
                virgl_composition::ObservationMode::DawnDesktop
            } else {
                configured_composition_mode_v1()
            },
            Config {
                lifecycle_generation: self.lifecycle_generation,
                context_id: 2,
                output_resource: self.resource_id,
                source_resources: [3, 4],
                vertex_resource: 5,
                output_width: self.fb_w,
                output_height: self.fb_h,
                output_stride: self.fb_pitch,
                backing_iova: arena.dma_base,
                backing_bytes: self.fb_bytes,
                sources,
            },
            self.negotiated_features,
            caps,
            arena.layout.queue_offset(),
        )?;
        if !self.wait_present_async_completion(SUBMIT_TIME_BUDGET_MS) {
            return Err(Error::Order);
        }
        self.virgl_composition = Some(GpuCompositionSessionV1::new(pipeline));
        for _ in 0..if dawn { 256 } else { 40 } {
            if self.virgl_composition.as_ref().unwrap().pipeline.phase() == Phase::Ready {
                return Ok(());
            }
            self.run_composition_command()?;
        }
        self.composition_error(Error::Order)
    }
    fn begin_composition_command(
        &mut self,
    ) -> Result<virgl_composition::Command, virgl_composition::Error> {
        use virgl_composition::Error;
        let fence_id = self.next_controlq_fence_id().ok_or(Error::Fence)?;
        let command = self
            .virgl_composition
            .as_mut()
            .ok_or(Error::Order)?
            .pipeline
            .begin(fence_id)?;
        if command.lifecycle_generation != self.lifecycle_generation
            || !self.prepare_composition_controlq_buffers(command)
            || !self.begin_controlq_submission_with_fence(
                command.bytes().len() as u32,
                command.response_bytes as u32,
                GpuControlqCompletionModeV1::Synchronous,
                None,
                Some(command.fence_id),
            )
        {
            return self.composition_error(Error::Request);
        }
        let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
        if session.pipeline.observation_mode() == virgl_composition::ObservationMode::DawnDesktop
            && session.work.ordinal > 0
        {
            if session.work.first_submit == 0 {
                session.work.first_submit = ui_runtime::rdtsc();
            }
            let wire = command.bytes();
            let word = |off: usize| u32::from_le_bytes(wire[off..off + 4].try_into().unwrap());
            match word(0) {
                0x207 => session.work.submits_3d += 1,
                0x205 => {
                    let units = if matches!(
                        session.pipeline.phase(),
                        virgl_composition::Phase::GrainTransfer
                            | virgl_composition::Phase::WorldTransfer(_)
                    ) {
                        1
                    } else {
                        4
                    };
                    session.work.uploaded_bytes +=
                        u64::from(word(36)) * u64::from(word(40)) * units;
                    session.work.transfers += 1;
                }
                _ => {}
            }
        }
        Ok(command)
    }
    fn complete_composition_command(
        &mut self,
        command: virgl_composition::Command,
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        let GpuControlqStateV1::Completed {
            transaction,
            response_type,
        } = &self.controlq_state
        else {
            return self.composition_error(Error::Response);
        };
        let Some(used) = transaction.used_receipt.as_ref() else {
            return self.composition_error(Error::Response);
        };
        let s = &transaction.submission;
        let expected_opcode = u32::from_le_bytes(command.bytes()[..4].try_into().unwrap());
        if transaction.notify_receipt.is_none()
            || self.queue_size != GPU_QUEUE_SIZE
            || s.lifecycle_generation != command.lifecycle_generation
            || used.lifecycle_generation != command.lifecycle_generation
            || command.lifecycle_generation != self.lifecycle_generation
            || s.fence_id != command.fence_id
            || used.fence_id != command.fence_id
            || s.request_type != expected_opcode
            || s.expected_head_id != 0
            || used.head_id != 0
            || used.used_idx != s.expected_used_idx
            || used.len as usize != command.response_bytes
            || *response_type != command.response_type
            || used.response_type != *response_type
        {
            return self.composition_error(Error::Response);
        }
        let mut response = [0u8; 24];
        fence(Ordering::Acquire);
        let descriptor = unsafe { ptr::read_volatile(self.desc_uva) };
        if descriptor.addr != self.req_phys
            || descriptor.len as usize != command.bytes().len()
            || descriptor.flags != VIRTQ_DESC_F_NEXT
            || descriptor.next != 1
        {
            return self.composition_error(Error::Request);
        }
        let mut actual = [0; virgl_composition::DESKTOP_COMMAND_BYTES];
        for (i, expected) in command.bytes().iter().enumerate() {
            actual[i] = unsafe { ptr::read_volatile(self.req_uva.add(i)) };
            if actual[i] != *expected {
                return self.composition_error(Error::Request);
            }
        }
        for (i, v) in response.iter_mut().enumerate() {
            *v = unsafe { ptr::read_volatile(self.resp_uva.add(i)) };
        }
        let receipt = CompositionCommandReceiptV1 {
            queue: libos_common::input_target_window::FrameCompletionV1 {
                lifecycle_generation: s.lifecycle_generation,
                command: s.request_type,
                response_type: *response_type,
                fence_id: s.fence_id,
                avail_idx: s.avail_idx,
                expected_used_idx: s.expected_used_idx,
                used_idx: used.used_idx,
                head_id: used.head_id,
                used_length: used.len,
                response_flags: u32::from_le_bytes(response[4..8].try_into().unwrap()),
            },
            context_id: command.context_id,
            request_bytes: descriptor.len,
            request_digest: Sha256::digest(&actual[..descriptor.len as usize]).into(),
        };
        let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
        if session.pipeline.pending() != Some(command) {
            return self.composition_error(Error::Request);
        }
        session
            .pipeline
            .complete(self.lifecycle_generation, used.used_idx, &response)?;
        if session.work.first_submit != 0 && session.work.counter_hz != 0 {
            session.pipeline.note_world_start(command.phase, || {
                ui_runtime::rdtsc()
                    .saturating_sub(session.work.first_submit)
                    .saturating_mul(1_000_000)
                    / session.work.counter_hz
            });
        }
        // Exactly the accepted flush frontier, after the earlier mandatory
        // readback and before held-receipt retention. Do not reuse its time.
        // Taking the callback consumes the one shot even when it returns None.
        // It must be passive, nonblocking and must not reenter GPU_LIFECYCLE.
        if command.phase == Phase::Frame(12) {
            if let Some(clock) = session.flush_clock.take() {
                session.accepted_flush_clock_ms = clock();
            }
        }
        session.last_terminal = Some(receipt);
        if let Phase::Frame(step) = command.phase {
            session.commands[step as usize] = Some(receipt);
            let mut packet = CompositionRequestPacketV1 {
                bytes: [0; virgl_composition::COMMAND_BYTES],
                len: descriptor.len,
            };
            let dst = packet
                .bytes
                .get_mut(..descriptor.len as usize)
                .ok_or(Error::Request)?;
            dst.copy_from_slice(&actual[..dst.len()]);
            session.requests[step as usize] = Some(packet);
        }
        Ok(())
    }
    fn run_composition_command(&mut self) -> Result<(), virgl_composition::Error> {
        let command = self.begin_composition_command()?;
        if !self.finish_synchronous_controlq(SUBMIT_SPIN_LIMIT, SUBMIT_TIME_BUDGET_MS) {
            return self.composition_error(virgl_composition::Error::Response);
        }
        self.complete_composition_command(command)
    }
    /// The completed command answered with the success of its own kind: no
    /// data for every command of a frame, the display info for the question
    /// the desktop asks between frames.
    fn completed_response_is_success(&mut self) -> bool {
        let GpuControlqStateV1::Completed { transaction, .. } = &self.controlq_state else {
            return false;
        };
        let expected = transaction.submission.expected_response_type;
        self.read_bound_completed_response().type_ == expected
    }
    fn retire_composition_terminal(&mut self) -> bool {
        let Some(last) = self
            .virgl_composition
            .as_ref()
            .and_then(|s| s.last_terminal)
        else {
            return false;
        };
        let GpuControlqStateV1::Completed { transaction, .. } = &self.controlq_state else {
            return false;
        };
        if transaction.submission.fence_id != last.queue.fence_id
            || transaction.submission.lifecycle_generation != self.lifecycle_generation
            || transaction.submission.completion_mode != GpuControlqCompletionModeV1::Synchronous
            || !self.completed_response_is_success()
        {
            return false;
        }
        self.controlq_state = GpuControlqStateV1::Idle;
        true
    }
    fn stage_composition(
        &mut self,
        sources: [CompositionSourceV1<'_>; 2],
    ) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Error, StagingKind};
        let session = self.virgl_composition.as_ref().ok_or(Error::Order)?;
        let spec = session.pipeline.staging().ok_or(Error::Staging)?;
        let whole_list = session.pipeline.uploads_list();
        let packed = session.pipeline.packs_ui_band();
        if session.pipeline.pending().is_some() || !self.retire_composition_terminal() {
            return self.composition_error(Error::Staging);
        }
        if spec.generation != self.lifecycle_generation {
            return self.composition_error(backing_site(line!()));
        }
        let vertices;
        let particles;
        let mut world_bytes;
        // What lies right behind them.
        let mut behind: &[u8] = &[];
        let bytes = match spec.kind {
            StagingKind::World(id) => {
                world_bytes = alloc::vec::Vec::new();
                world_bytes
                    .try_reserve_exact(spec.bytes as usize)
                    .map_err(|_| Error::Backing)?;
                world_bytes.resize(spec.bytes as usize, 0);
                let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
                let started = ui_runtime::rdtsc();
                session.pipeline.decode_world(id, &mut world_bytes)?;
                if session.work.counter_hz != 0 {
                    let ticks = ui_runtime::rdtsc().saturating_sub(started);
                    session.pipeline.note_world_decode(
                        ticks.saturating_mul(1_000_000) / session.work.counter_hz,
                    );
                }
                world_bytes.as_slice()
            }
            StagingKind::Grains if !whole_list => self.dawn_trail.as_slice(),
            StagingKind::Grains => {
                particles = self
                    .dawn_resident_grains
                    .as_ref()
                    .ok_or(Error::Staging)?
                    .clone();
                behind = self.dawn_trail.as_slice();
                particles.as_slice()
            }
            StagingKind::Source(i) => sources[i as usize].pixels,
            StagingKind::Vertices => {
                vertices = self
                    .virgl_composition
                    .as_ref()
                    .unwrap()
                    .pipeline
                    .vertex_bytes()
                    .ok_or(Error::Staging)?;
                &vertices
            }
        };
        use virgl_composition::raster;
        let expand = self.split_output() && spec.kind == StagingKind::Source(1);
        let stage_len = spec.bytes as usize;
        if expand {
            let g = sources[1].geometry;
            if (g.width, g.height) != raster::OUTPUT
                || g.stride != spec.stride
                || spec.stride != raster::PITCH * raster::SCALE
                || stage_len != raster::BYTES * 9
                || bytes.len() != raster::BYTES
            {
                return self.composition_error(Error::Staging);
            }
        } else if packed {
            let g = sources[1].geometry;
            let band = spec.region.ok_or(Error::Staging)?;
            if g != self
                .virgl_composition
                .as_ref()
                .ok_or(Error::Order)?
                .pipeline
                .config()
                .sources[1]
                || g.stride.checked_mul(g.height).map(|n| n as usize) != Some(bytes.len())
                || band.width.checked_mul(4) != Some(spec.stride)
                || band.height.checked_mul(spec.stride) != Some(spec.bytes)
                || band.x.checked_add(band.width).is_none_or(|x| x > g.width)
                || band.y.checked_add(band.height).is_none_or(|y| y > g.height)
            {
                return self.composition_error(Error::Staging);
            }
        } else if bytes.len().checked_add(behind.len()) != Some(stage_len) {
            return self.composition_error(Error::Staging);
        }
        let arena = self
            .composition_backing()
            .ok_or_else(|| backing_site(line!()))?;
        let offset = spec
            .iova
            .checked_sub(arena.dma_base)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| backing_site(line!()))?;
        if offset
            .checked_add(stage_len)
            .is_none_or(|end| end > arena.layout.queue_offset())
        {
            return self.composition_error(backing_site(line!()));
        }
        let staged_base = arena.cpu_base + offset;
        let source_start = bytes.as_ptr() as usize;
        let arena_end = arena.cpu_base + arena.layout.total_pages() * 4096;
        let within = |part: &[u8]| {
            let start = part.as_ptr() as usize;
            start
                .checked_add(part.len())
                .is_none_or(|end| start < arena_end && arena.cpu_base < end)
        };
        if within(bytes) || within(behind) {
            return self.composition_error(backing_site(line!()));
        }
        if expand {
            // The synchronous terminal was retired above. The source is a
            // stable, smaller private image. Only the device owns a 4K copy.
            let area = spec
                .region
                .map_or([0, 0, raster::OUTPUT.0, raster::OUTPUT.1], |r| {
                    [r.x, r.y, r.width, r.height]
                });
            if !unsafe {
                raster::expand(
                    (source_start, raster::PITCH, bytes.len()),
                    (staged_base, spec.stride, stage_len),
                    matches!(self.controlq_state, GpuControlqStateV1::Idle),
                    area,
                )
            } {
                return self.composition_error(Error::Staging);
            }
        } else if packed {
            let band = spec.region.ok_or(Error::Staging)?;
            let pitch = sources[1].geometry.stride as usize;
            let start = band.offset(pitch as u32) as usize;
            let span = spec.stride as usize;
            // The preceding command has returned the whole upload slot.
            // Destination y on the GPU need not equal a DMA row number.
            for y in 0..band.height as usize {
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr().add(start + y * pitch),
                        (staged_base as *mut u8).add(y * span),
                        span,
                    );
                }
            }
        } else if let Some(region) = spec.region {
            // The checked transfer box and the physical staging rows use the
            // same stride/offset; bytes outside the box belong to other uses
            // of the DMA arena and are never uploaded to this texture.
            let stride = spec.stride as usize;
            let width = region.width as usize * 4;
            let first =
                usize::try_from(region.offset(spec.stride)).map_err(|_| backing_site(line!()))?;
            let height = region.height as usize;
            if first
                .checked_add((height - 1) * stride)
                .and_then(|p| p.checked_add(width))
                .is_none_or(|end| end > bytes.len())
            {
                return self.composition_error(backing_site(line!()));
            }
            for y in 0..height {
                let offset = first + y * stride;
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr().add(offset),
                        (staged_base as *mut u8).add(offset),
                        width,
                    );
                }
            }
        } else {
            unsafe {
                let staged = staged_base as *mut u8;
                ptr::copy_nonoverlapping(bytes.as_ptr(), staged, bytes.len());
                ptr::copy_nonoverlapping(behind.as_ptr(), staged.add(bytes.len()), behind.len());
            }
        }
        fence(Ordering::Release);
        if let Some(digest) = spec.identity.and_then(|id| id.bgra_digest) {
            let staged = unsafe { slice::from_raw_parts(staged_base as *const u8, stage_len) };
            let actual = if packed {
                // A witnessed upload always covers every row, even if only
                // a small region of the previous desktop was damaged.
                let band = spec.region.ok_or(Error::Staging)?;
                let hash = &mut self
                    .virgl_composition
                    .as_mut()
                    .ok_or(Error::Order)?
                    .ui_staging_digest;
                if band.y == 0 {
                    *hash = Sha256::new();
                }
                hash.update(staged);
                (band.y + band.height == sources[1].geometry.height)
                    .then(|| <[u8; 32]>::from(core::mem::take(hash).finalize()))
            } else {
                Some(Sha256::digest(staged).into())
            };
            if actual.is_some_and(|computed| computed != digest) {
                return self.composition_error(Error::Digest);
            }
        }
        self.virgl_composition
            .as_mut()
            .unwrap()
            .pipeline
            .staged(spec)
    }
    fn composition_pixel_digests(&self) -> Option<virgl_composition::PixelDigests> {
        let c = self.virgl_composition.as_ref()?.pipeline.config();
        if c.backing_bytes != self.fb_bytes
            || c.output_width != self.fb_w
            || c.output_height != self.fb_h
            || c.output_stride != self.fb_pitch
        {
            return None;
        }
        fence(Ordering::Acquire);
        Some(composition_pixel_digests_with(
            self.fb_bytes as usize / 4,
            |i| {
                let mut p = [0; 4];
                for (j, v) in p.iter_mut().enumerate() {
                    *v = unsafe {
                        ptr::read_volatile((self.fb_base_uva as *const u8).add(i * 4 + j))
                    };
                }
                p
            },
        ))
    }
    fn compose_frame(
        &mut self,
        ordinal: u32,
        sources: [CompositionSourceV1<'_>; 2],
    ) -> Result<CompositionHeldReceiptV1, virgl_composition::Error> {
        self.compose_frame_with_clock(ordinal, sources, None)
    }
    fn compose_frame_with_clock(
        &mut self,
        ordinal: u32,
        sources: [CompositionSourceV1<'_>; 2],
        clock: Option<fn() -> Option<u64>>,
    ) -> Result<CompositionHeldReceiptV1, virgl_composition::Error> {
        use virgl_composition::{Error, Phase, SurfaceInput};
        let arena = self
            .composition_backing()
            .ok_or_else(|| backing_site(line!()))?;
        let cfg = self
            .virgl_composition
            .as_ref()
            .ok_or(Error::Order)?
            .pipeline
            .config();
        let a = sources[0].pixels.as_ptr() as usize;
        let b = sources[1].pixels.as_ptr() as usize;
        if sources
            .iter()
            .enumerate()
            .any(|(i, s)| !disjoint_composition_source_v1(*s, cfg.sources[i], arena))
            || a < b.saturating_add(sources[1].pixels.len())
                && b < a.saturating_add(sources[0].pixels.len())
        {
            return self.composition_error(Error::Staging);
        }
        let session = self.virgl_composition.as_mut().unwrap();
        session.begin_frame(
            ordinal,
            sources.map(|s| SurfaceInput {
                identity: s.identity,
                x: s.x,
                y: s.y,
            }),
            clock,
        )?;
        for _ in 0..20 {
            match self.virgl_composition.as_ref().unwrap().pipeline.phase() {
                Phase::Staging(_) => self.stage_composition(sources)?,
                Phase::Frame(_) => self.run_composition_command()?,
                Phase::Pixels => {
                    let pixels = self
                        .composition_pixel_digests()
                        .ok_or_else(|| backing_site(line!()))?;
                    self.virgl_composition
                        .as_mut()
                        .unwrap()
                        .pipeline
                        .retain_readback(self.lifecycle_generation, ordinal, pixels)?;
                }
                Phase::Held => return self.virgl_composition.as_mut().unwrap().retain_held(),
                _ => return self.composition_error(Error::Order),
            }
        }
        self.composition_error(Error::Order)
    }
    /// The first frame of a new output is complete: the scanout takes it and
    /// the output shown until now is released, in that order, so the display
    /// goes from one whole picture to the next. The commands belong to the
    /// session (legacy commands are refused while it lives).
    fn finish_output_handover(&mut self) -> Result<(), virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        if !self.output_handover_pending() {
            return Ok(());
        }
        let retiring = self.scanout_resource_id;
        self.virgl_composition
            .as_mut()
            .ok_or(Error::Order)?
            .pipeline
            .begin_handover(retiring)?;
        for _ in 0..4 {
            self.run_composition_command()?;
        }
        if self.virgl_composition.as_ref().unwrap().pipeline.phase() != Phase::Ready {
            return self.composition_error(Error::Order);
        }
        self.scanout_resource_id = self.resource_id;
        self.scanout_w = self.fb_w;
        self.scanout_h = self.fb_h;
        reset_present_stats_for_mode(self.fb_w, self.fb_h);
        crate::serial_println!(
            "[GUI][GPU] output {} {}x{} on scanout, output {} released",
            self.resource_id,
            self.fb_w,
            self.fb_h,
            retiring
        );
        Ok(())
    }
    /// The size the display asks for, asked by the session between frames.
    fn composition_display_info(&mut self) -> Result<(u32, u32), virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        self.virgl_composition
            .as_mut()
            .ok_or(Error::Order)?
            .pipeline
            .begin_display_info()?;
        self.run_composition_command()?;
        if self.virgl_composition.as_ref().unwrap().pipeline.phase() != Phase::Ready {
            return self.composition_error(Error::Order);
        }
        // Like a shared upload, the question is no part of a frame: the
        // window atlas stays with the desktop after it.
        let session = self.virgl_composition.as_mut().unwrap();
        session.shared_detached = session.last_terminal.map(|t| t.queue.fence_id);
        fence(Ordering::Acquire);
        let response =
            unsafe { ptr::read_volatile(self.resp_uva as *const VirtioGpuRespDisplayInfo) };
        let first = response.pmodes[0];
        Ok(if first.enabled != 0 {
            (first.r.width, first.r.height)
        } else {
            (0, 0)
        })
    }
    fn cleanup_composition(
        &mut self,
    ) -> Result<CompositionClosedReceiptV1, virgl_composition::Error> {
        use virgl_composition::{Error, Phase};
        if self.dawn_flight.is_some() {
            self.poll_desktop_flight(true)?;
        }
        self.poll_window_audit(true)?;
        let session = self.virgl_composition.as_mut().ok_or(Error::Order)?;
        session.pipeline.begin_cleanup()?;
        for _ in 0..virgl_composition::CLEANUP_COMMANDS {
            if self.virgl_composition.as_ref().unwrap().pipeline.phase() == Phase::Closed {
                break;
            }
            self.run_composition_command()?;
        }
        let session = self.virgl_composition.as_ref().unwrap();
        if session.pipeline.phase() != Phase::Closed {
            return self.composition_error(Error::Order);
        }
        session.closed_receipt().ok_or(Error::Response)
    }
}

fn begin_request_matches_submission(bytes: &[u8], s: &GpuControlqSubmissionV1) -> bool {
    (core::mem::size_of::<VirtioGpuCtrlHdr>()..=128).contains(&bytes.len())
        && u32::from_le_bytes(bytes[..4].try_into().unwrap()) == s.request_type
        && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) == VIRTIO_GPU_FLAG_FENCE
        && u64::from_le_bytes(bytes[8..16].try_into().unwrap()) == s.fence_id
}

pub(crate) fn begin_virgl_composition(
    sources: [CompositionGeometryV1; 2],
) -> Result<u64, libos_common::mac_graphics_begin_observation::BeginObservationV1> {
    use libos_common::mac_graphics_begin_observation::BeginObservationV1;
    use virgl_composition::Error;
    let requested_sources = sources.map(|s| [s.width, s.height, s.stride]);
    let failure = |e: Error, runtime| BeginObservationV1 {
        error: match e {
            Error::Feature => 1,
            Error::Capset => 2,
            Error::Geometry => 3,
            Error::Backing => 4,
            Error::Identity => 5,
            Error::Order => 6,
            Error::Fence => 7,
            Error::Generation => 8,
            Error::Staging => 9,
            Error::Request => 10,
            Error::Response => 11,
            Error::Device(_) => 12,
            Error::Digest => 13,
            Error::Payload => 14,
        },
        device_response: if let Error::Device(v) = e {
            Some(v)
        } else {
            None
        },
        requested_sources,
        runtime,
    };
    let mut rt =
        try_lock_runtime("composition_begin").ok_or_else(|| failure(Error::Order, None))?;
    let before = rt.begin_observation_before();
    if !GPU_HEALTHY.load(Ordering::Acquire) {
        return Err(failure(
            Error::Order,
            Some(rt.begin_observation_after(before)),
        ));
    }
    rt.start_composition(sources)
        .map_err(|e| failure(e, Some(rt.begin_observation_after(before))))?;
    Ok(rt.lifecycle_generation)
}
pub(crate) fn compose_frame_held(
    generation: u64,
    ordinal: u32,
    sources: [CompositionSourceV1<'_>; 2],
) -> Result<CompositionHeldReceiptV1, virgl_composition::Error> {
    let mut rt = try_lock_runtime("composition_frame").ok_or(virgl_composition::Error::Order)?;
    if generation != rt.lifecycle_generation || !rt.lifecycle_consistent_active(generation) {
        return rt.composition_error(virgl_composition::Error::Generation);
    }
    rt.compose_frame(ordinal, sources)
}
/// A closed interaction entry. The supplied Kind2 clock is passive and may not
/// take/reenter GPU_LIFECYCLE or invoke effects, dispatch, telemetry or a timer.
/// Its missing sample does not change the queue/ACK/cleanup state machine.
pub(crate) fn compose_frame_held_interaction(
    generation: u64,
    ordinal: u32,
    sources: [CompositionSourceV1<'_>; 2],
    clock: fn() -> Option<u64>,
) -> Result<CompositionHeldReceiptV1, virgl_composition::Error> {
    let mut rt =
        try_lock_runtime("composition_interaction_frame").ok_or(virgl_composition::Error::Order)?;
    if generation != rt.lifecycle_generation || !rt.lifecycle_consistent_active(generation) {
        return rt.composition_error(virgl_composition::Error::Generation);
    }
    if rt.virgl_composition.as_ref().is_none_or(|session| {
        session.pipeline.observation_mode() != virgl_composition::ObservationMode::Interaction12
    }) {
        return rt.composition_error(virgl_composition::Error::Order);
    }
    rt.compose_frame_with_clock(ordinal, sources, Some(clock))
}
pub(crate) fn bind_composition_record(
    held: CompositionHeldReceiptV1,
    digest: abi::proof::Digest256,
) -> Result<(), virgl_composition::Error> {
    let mut rt = try_lock_runtime("composition_bind").ok_or(virgl_composition::Error::Order)?;
    rt.virgl_composition
        .as_mut()
        .ok_or(virgl_composition::Error::Order)?
        .bind_record(held, digest)
}
pub(crate) fn composition_frame_domain(
    held: CompositionHeldReceiptV1,
    scope: &libos_common::input_target_window::Scope,
) -> Result<CompositionFrameDomainV1, &'static str> {
    let mut rt = try_lock_runtime("composition_domain").ok_or("composition_runtime_unavailable")?;
    let result = (|| {
        let session = rt
            .virgl_composition
            .as_ref()
            .ok_or("composition_session_missing")?;
        if session.pipeline.phase() != virgl_composition::Phase::Held
            || session.held != Some(held)
            || held.lifecycle_generation != rt.lifecycle_generation
        {
            return Err("composition_hold_mismatch");
        }
        let custody = rt
            .lifecycle_custody
            .as_ref()
            .ok_or("composition_custody_missing")?;
        let binding = custody
            .graphics_binding
            .ok_or("composition_binding_missing")?;
        let transport = custody.transport.ok_or("composition_transport_missing")?;
        if binding.binding.res_id != scope.expected_gpu.binding_resource
            || binding.binding_generation != scope.expected_gpu.binding_generation
            || binding.hardware_domain != scope.expected_gpu.hardware_domain
            || binding.endpoint != scope.expected_gpu.endpoint
            || transport.binding != binding.binding
        {
            return Err("composition_gpu_scope_mismatch");
        }
        let owner = custody
            .backing_dma
            .as_ref()
            .ok_or("composition_dma_missing")?;
        if !custody.is_runtime_owned()
            || owner.manager.regions().len() != 1
            || owner.manager.regions()[0].id() != owner.region_id
        {
            return Err("composition_arena_ambiguous");
        }
        let arena = &owner.manager.regions()[0];
        let (irq, configuration) =
            crate::drivers::input::virtio_input::observe_graphics_frame_irq()?;
        Ok(CompositionFrameDomainV1 {
            framebuffer_pfn: arena.phys_pfn(),
            arena_pages: arena.page_count(),
            scanout_id: 0,
            actual_hardware_domain: binding.hardware_domain,
            dma: custody
                .dma_gate
                .observation()
                .ok_or("composition_dma_observation_missing")?,
            irq,
            configuration,
        })
    })();
    if result.is_err() {
        let _ = rt.composition_error::<()>(virgl_composition::Error::Identity);
    }
    result
}
pub(crate) fn acknowledge_composition_frame(
    held: CompositionHeldReceiptV1,
    digest: abi::proof::Digest256,
) -> Result<CompositionAckReceiptV1, virgl_composition::Error> {
    let mut rt = try_lock_runtime("composition_ack").ok_or(virgl_composition::Error::Order)?;
    rt.virgl_composition
        .as_mut()
        .ok_or(virgl_composition::Error::Order)?
        .ack(held, digest)
}
pub(crate) fn composition_close_failure(
    stage: u32,
    error: virgl_composition::Error,
) -> libos_common::mac_graphics_frame::CloseFailureV1 {
    use libos_common::mac_graphics_frame::CloseFailureV1 as Failure;
    use virgl_composition::Error;
    if let Error::Device(response) = error {
        return Failure::device(stage, response);
    }
    Failure::new(
        stage,
        match error {
            Error::Feature => 200,
            Error::Capset => 201,
            Error::Geometry => 202,
            Error::Backing => 203,
            Error::Identity => 204,
            Error::Order => 205,
            Error::Fence => 206,
            Error::Generation => 207,
            Error::Staging => 208,
            Error::Request => 209,
            Error::Response => 210,
            Error::Digest => 212,
            Error::Payload => 213,
            Error::Device(_) => unreachable!(),
        },
    )
}
pub(crate) fn close_virgl_composition(
    generation: u64,
) -> Result<CompositionClosedReceiptV1, virgl_composition::Error> {
    let mut rt = try_lock_runtime("composition_cleanup").ok_or(virgl_composition::Error::Order)?;
    if generation != rt.lifecycle_generation {
        return rt.composition_error(virgl_composition::Error::Generation);
    }
    rt.cleanup_composition()
}
/// Reduce availability on source retirement or a failed actor pixel oracle.
/// The exact lifecycle remains retained; this grants no retry/cleanup/reuse.
pub(crate) fn invalidate_virgl_composition(
    generation: u64,
) -> Result<(), virgl_composition::Error> {
    let mut rt =
        try_lock_runtime("composition_invalidate").ok_or(virgl_composition::Error::Order)?;
    if generation != rt.lifecycle_generation {
        return rt.composition_error(virgl_composition::Error::Generation);
    }
    let session = rt
        .virgl_composition
        .as_mut()
        .ok_or(virgl_composition::Error::Order)?;
    session.invalidate(virgl_composition::Error::Identity);
    Ok(())
}
pub(crate) fn closed_composition_evidence() -> Option<CompositionPhysicalClosedReceiptV1> {
    closed_output_evidence().map(ClosedOutputV1::composition)
}
// Held readback only. The runtime may validate pixels while borrowing this
// frozen range; no CPU2D copy or TRANSFER_TO_HOST_2D occurs.
// The callback runs under GPU_LIFECYCLE: read pixels and return owned facts
// only. No GPU getter/re-entry, GTK/UI lookup, serial publication or ACK wait.
// Obtain HeldReceipt and composition_frame_domain beforehand, then construct
// and publish the common/host envelope after the callback returns.
pub(crate) fn with_composition_held_pixels<T>(
    held: CompositionHeldReceiptV1,
    read: impl FnOnce(&[u8]) -> T,
) -> Result<T, virgl_composition::Error> {
    let mut rt = try_lock_runtime("composition_pixels").ok_or(virgl_composition::Error::Order)?;
    let s = rt
        .virgl_composition
        .as_ref()
        .ok_or(virgl_composition::Error::Order)?;
    if s.pipeline.phase() != virgl_composition::Phase::Held
        || s.held != Some(held)
        || rt.composition_pixel_digests() != held.facts.pixels
    {
        return rt.composition_error(virgl_composition::Error::Digest);
    }
    let pixels =
        unsafe { slice::from_raw_parts(rt.fb_base_uva as *const u8, rt.fb_bytes as usize) };
    Ok(read(pixels))
}

// Hash all GPU readback bytes in fixed stack chunks. The caller retains the
// existing Acquire fence, runtime ownership, and four volatile byte reads per
// pixel; this helper changes only Sha256 update granularity.
fn composition_pixel_digests_with(
    pixels: usize,
    mut read_pixel: impl FnMut(usize) -> [u8; 4],
) -> virgl_composition::PixelDigests {
    const CHUNK_PIXELS: usize = 256;
    let mut bgra = Sha256::new();
    let mut rgb = Sha256::new();
    let mut bgra_bytes = [0u8; CHUNK_PIXELS * 4];
    let mut rgb_bytes = [0u8; CHUNK_PIXELS * 3];
    let mut start = 0;
    while start < pixels {
        let count = (pixels - start).min(CHUNK_PIXELS);
        for index in 0..count {
            let p = read_pixel(start + index);
            bgra_bytes[index * 4..index * 4 + 4].copy_from_slice(&p);
            rgb_bytes[index * 3..index * 3 + 3].copy_from_slice(&[p[2], p[1], p[0]]);
        }
        bgra.update(&bgra_bytes[..count * 4]);
        rgb.update(&rgb_bytes[..count * 3]);
        start += count;
    }
    virgl_composition::PixelDigests {
        rgb: rgb.finalize().into(),
        bgra: bgra.finalize().into(),
    }
}

#[cfg(test)]
mod composition_runtime_tests {
    use super::controlq_fsm_tests::FakeGpuQueueV1;
    use super::*;
    use virgl_composition::{Config, Error, ObservationMode, Phase, StagingKind, SurfaceInput};
    #[test]
    fn chunked_readback_keeps_all_reads_in_order_and_scalar_digest_at_tails() {
        for count in [0, 1, 255, 256, 257, 511, 512, 513] {
            let mut bgra = Sha256::new();
            let mut rgb = Sha256::new();
            let mut reads = Vec::new();
            let actual = composition_pixel_digests_with(count, |index| {
                reads.push(index);
                let p = (index as u32).wrapping_mul(0x09070503).to_le_bytes();
                bgra.update(p);
                rgb.update([p[2], p[1], p[0]]);
                p
            });
            assert_eq!(reads, (0..count).collect::<Vec<_>>());
            assert_eq!(actual.bgra, <[u8; 32]>::from(bgra.finalize()));
            assert_eq!(actual.rgb, <[u8; 32]>::from(rgb.finalize()));
        }
        let mut f = Fixture::new();
        let bytes = (0..256)
            .map(|i| (i as u8).wrapping_mul(7))
            .collect::<Vec<_>>();
        f.arena.0[..256].copy_from_slice(&bytes);
        let actual = f.queue.runtime.composition_pixel_digests().unwrap();
        let rgb: Vec<u8> = bytes
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        assert_eq!(actual.bgra, <[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_eq!(actual.rgb, <[u8; 32]>::from(Sha256::digest(&rgb)));
        // Memory after the exact backing extent is excluded.
        f.arena.0[256..].fill(0x12);
        assert_eq!(f.queue.runtime.composition_pixel_digests().unwrap(), actual);
    }
    pub(super) fn closed_receipt_fixture_for_input_stop() -> CompositionPhysicalClosedReceiptV1 {
        closed_receipt_fixture_for_mode(ObservationMode::Baseline3)
    }
    pub(super) fn closed_receipt_fixture_for_mode(
        mode: ObservationMode,
    ) -> CompositionPhysicalClosedReceiptV1 {
        let mut f = Fixture::with_mode(mode);
        f.ready();
        for ordinal in 1..=composition_frame_limit_v1(mode) {
            let held = f.frame(ordinal, false);
            f.ack(held);
        }
        f.queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .pipeline
            .begin_cleanup()
            .unwrap();
        for _ in 0..21 {
            f.command();
        }
        assert_eq!(f.phase(), Phase::Closed);
        let composition = f
            .queue
            .runtime
            .virgl_composition
            .as_ref()
            .unwrap()
            .closed_receipt()
            .unwrap();
        CompositionPhysicalClosedReceiptV1 {
            physical: libos_common::input_target_window::GpuClosedV1 {
                lifecycle_generation: composition.lifecycle_generation,
                completed_frames: composition.completed_frames,
                close_steps: 127,
                unregister_count: 1,
                cpu_unmapped: 1,
                last_frame_digest: composition.last_ack.unwrap().record_digest,
                ..Default::default()
            },
            composition,
        }
    }
    #[test]
    fn close_error_projection_keeps_actual_boundary_and_full_device_word() {
        use libos_common::mac_graphics_frame::{
            CloseFailureV1 as Failure, close_failure_reason_label,
        };
        for stage in [9, 10] {
            for (error, code) in [
                (Error::Order, 205),
                (Error::Request, 209),
                (Error::Response, 210),
                (Error::Digest, 212),
                (Error::Payload, 213),
            ] {
                assert_eq!(
                    composition_close_failure(stage, error),
                    Failure::new(stage, code)
                );
                assert!(close_failure_reason_label(stage, code).is_some());
            }
            for raw in [0, 34, 103, 0x1205, u32::MAX] {
                let failure = composition_close_failure(stage, Error::Device(raw));
                assert_eq!(failure, Failure::device(stage, raw));
                assert_eq!(
                    close_failure_reason_label(failure.stage, failure.reason),
                    Some("virgl_device_response")
                );
            }
        }
    }

    #[repr(align(4096))]
    struct FixtureArena([u8; 6 * 4096]);
    struct Fixture {
        queue: FakeGpuQueueV1,
        arena: Box<FixtureArena>,
        sources: [Vec<u8>; 2],
    }
    fn caps() -> [u8; virgl_composition::CAPSET_BYTES] {
        let mut b = [0; virgl_composition::CAPSET_BYTES];
        for (off, v) in [
            (0, 1),
            (4, 2),
            (68, 2),
            (264, 300),
            (280, 1),
            (288, 1 << 5),
            (300, 1),
        ] {
            b[off..off + 4].copy_from_slice(&u32::to_le_bytes(v));
        }
        b
    }
    #[test]
    fn begin_observation_does_not_join_next_request_bytes_to_previous_transaction() {
        let mut f = Fixture::new();
        let before = f.queue.runtime.begin_observation_before();
        let issued = f.command(); // actual queue fixture completes the first bootstrap command
        let previous = f.queue.runtime.begin_observation_after(before);
        let command = previous.command.unwrap();
        assert!(command.request.is_some());
        assert_eq!(command.fence, issued.fence_id);
        assert!(command.fence > before.fence_before);
        let fence = f.queue.runtime.next_controlq_fence_id().unwrap();
        let next = f
            .queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .pipeline
            .begin(fence)
            .unwrap();
        assert!(f.queue.runtime.prepare_composition_controlq_buffers(next));
        // Request memory has changed, while the retained transaction still
        // describes the previous terminal. Preserve that terminal, not new bytes.
        let after = f.queue.runtime.begin_observation_after(before);
        let retained = after.command.unwrap();
        assert_eq!(retained.fence, command.fence);
        assert_eq!(retained.response_type, command.response_type);
        assert!(retained.request.is_none());
        let mut raw = command.request.unwrap().0;
        let submission = f.queue.runtime.controlq_state.submission().unwrap();
        assert!(begin_request_matches_submission(&raw[..24], submission));
        for at in [0, 4, 8] {
            let old = raw[at];
            raw[at] ^= 0x80;
            assert!(!begin_request_matches_submission(&raw[..24], submission));
            raw[at] = old;
        }
        assert!(!begin_request_matches_submission(&raw[..23], submission));
    }
    impl Fixture {
        fn new() -> Self {
            Self::with_mode(ObservationMode::Baseline3)
        }
        fn with_mode(mode: ObservationMode) -> Self {
            Self::with_output(mode, virgl_composition::DESKTOP_OUTPUTS[0]).unwrap()
        }
        fn with_output(mode: ObservationMode, output: u32) -> Result<Self, Error> {
            reset_health();
            let mut queue = FakeGpuQueueV1::new();
            let mut arena = Box::new(FixtureArena([0xcc; 6 * 4096]));
            let rt = &mut queue.runtime;
            rt.render_path = GpuRenderPathV1::VirglClearRequired;
            rt.negotiated_features |= VIRTIO_GPU_F_VIRGL;
            rt.fb_base_uva = arena.0.as_mut_ptr() as usize;
            rt.fb_base_phys = 0x8000_0000;
            rt.fb_bytes = 256;
            rt.fb_w = 8;
            rt.fb_h = 8;
            rt.fb_pitch = 32;
            let resource_pages = if mode == ObservationMode::DawnDesktop {
                3
            } else {
                0
            };
            let layout =
                GpuDmaBackingLayoutV1::with_resource_pages(8, 8, 32, resource_pages).unwrap();
            rt.backing = GpuBackingViewV1::new(
                layout,
                rt.fb_base_uva,
                rt.fb_base_phys,
                layout.total_pages() as u64,
            );
            let geometry = CompositionGeometryV1 {
                width: 2,
                height: 2,
                stride: 8,
            };
            let config = Config {
                lifecycle_generation: 7,
                context_id: 2,
                output_resource: output,
                source_resources: [3, 4],
                vertex_resource: 5,
                output_width: 8,
                output_height: 8,
                output_stride: 32,
                backing_iova: rt.fb_base_phys,
                backing_bytes: 256,
                sources: [geometry; 2],
            };
            // Fixture admission, not real source/queue/DMA authority.
            rt.virgl_composition = Some(GpuCompositionSessionV1::new(composition_pipeline_v1(
                mode,
                config,
                1,
                &caps(),
                rt.backing.unwrap().layout.queue_offset(),
            )?));
            Ok(Self {
                queue,
                arena,
                sources: [[11, 23, 47, 255].repeat(4), [0, 0, 128, 128].repeat(4)],
            })
        }
        fn inputs(&self, revision: u64) -> [CompositionSourceV1<'_>; 2] {
            core::array::from_fn(|i| CompositionSourceV1 {
                pixels: &self.sources[i],
                geometry: CompositionGeometryV1 {
                    width: 2,
                    height: 2,
                    stride: 8,
                },
                identity: CompositionIdentityV1 {
                    owner_id: 10 + i as u64,
                    window_id: 20 + i as u64,
                    surface_id: 31,
                    revision,
                    bgra_digest: Some(Sha256::digest(&self.sources[i]).into()),
                },
                x: 1 + i as u32,
                y: 2 + i as u32,
            })
        }
        fn phase(&self) -> Phase {
            self.queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .pipeline
                .phase()
        }
        fn publish(&mut self, c: virgl_composition::Command, drift: u8) {
            let s = self.queue.runtime.controlq_state.submission().unwrap();
            let mut hdr = VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_RESP_OK_NODATA,
                flags: VIRTIO_GPU_FLAG_FENCE,
                fence_id: c.fence_id,
                ctx_id: c.context_id,
                ..VirtioGpuCtrlHdr::default()
            };
            if drift == 1 {
                hdr.fence_id += 1;
            }
            if drift == 2 {
                hdr.ctx_id += 1;
            }
            unsafe {
                ptr::write_volatile(self.queue.resp.as_mut_ptr().cast::<VirtioGpuCtrlHdr>(), hdr);
                let ring = addr_of_mut!((*self.queue.used).ring).cast::<VirtqUsedElem>();
                ptr::write_volatile(
                    ring.add((s.expected_used_idx.wrapping_sub(1) % GPU_QUEUE_SIZE) as usize),
                    VirtqUsedElem {
                        id: if drift == 3 { 1 } else { 0 },
                        len: if drift == 4 { 25 } else { 24 },
                    },
                );
                fence(Ordering::Release);
                ptr::write_volatile(addr_of_mut!((*self.queue.used).idx), s.expected_used_idx);
            }
        }
        fn command(&mut self) -> virgl_composition::Command {
            let c = self.queue.runtime.begin_composition_command().unwrap();
            self.publish(c, 0);
            assert!(matches!(
                self.queue.runtime.poll_controlq_once(),
                GpuControlqObservationV1::Completed { .. }
            ));
            self.queue.runtime.complete_composition_command(c).unwrap();
            c
        }
        fn ready(&mut self) {
            for _ in 0..80 {
                if self.phase() == Phase::Ready {
                    return;
                }
                self.command();
            }
            panic!("bounded fixture bootstrap");
        }
        fn reject_legacy(&mut self) {
            let request = *self.queue.req;
            let response = *self.queue.resp;
            let avail = self.queue.runtime.driver_avail_idx;
            let phase = self.phase();
            assert!(!self.queue.runtime.prepare_controlq_buffers([0u8; 128], 24));
            assert!(self.queue.runtime.display_info_mode().is_none());
            assert!(!self.queue.runtime.cmd_resource_create_2d());
            assert!(!self.queue.runtime.cmd_resource_attach_backing_1());
            assert!(!self.queue.runtime.cmd_resource_flush_async(
                1,
                VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1
                },
                None
            ));
            assert!(!self.queue.runtime.staging_terminal_quiescent());
            assert_eq!(*self.queue.req, request);
            assert_eq!(*self.queue.resp, response);
            assert_eq!(self.queue.runtime.driver_avail_idx, avail);
            assert_eq!(self.phase(), phase);
        }
        fn frame(&mut self, ordinal: u32, guard_every_step: bool) -> CompositionHeldReceiptV1 {
            self.frame_with_clock(ordinal, guard_every_step, None)
        }
        fn begin_frame_with_clock(&mut self, ordinal: u32, clock: Option<fn() -> Option<u64>>) {
            let inputs = self.inputs(u64::from(ordinal)).map(|s| SurfaceInput {
                identity: s.identity,
                x: s.x,
                y: s.y,
            });
            self.queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .begin_frame(ordinal, inputs, clock)
                .unwrap();
        }
        fn frame_with_clock(
            &mut self,
            ordinal: u32,
            guard_every_step: bool,
            clock: Option<fn() -> Option<u64>>,
        ) -> CompositionHeldReceiptV1 {
            self.begin_frame_with_clock(ordinal, clock);
            for _ in 0..20 {
                if guard_every_step {
                    self.reject_legacy();
                }
                match self.phase() {
                    Phase::Held => {
                        return self
                            .queue
                            .runtime
                            .virgl_composition
                            .as_mut()
                            .unwrap()
                            .retain_held()
                            .unwrap();
                    }
                    _ => self.frame_step(ordinal),
                }
            }
            panic!("bounded fixture frame");
        }
        fn frame_step(&mut self, ordinal: u32) {
            match self.phase() {
                Phase::Staging(kind) => {
                    let src0 = self.sources[0].clone();
                    let src1 = self.sources[1].clone();
                    let meta = self
                        .inputs(u64::from(ordinal))
                        .map(|s| (s.geometry, s.identity, s.x, s.y));
                    let sources = core::array::from_fn(|i| CompositionSourceV1 {
                        pixels: if i == 0 { &src0 } else { &src1 },
                        geometry: meta[i].0,
                        identity: meta[i].1,
                        x: meta[i].2,
                        y: meta[i].3,
                    });
                    let rt = &mut self.queue.runtime;
                    let iova = rt
                        .virgl_composition
                        .as_ref()
                        .unwrap()
                        .pipeline
                        .staging()
                        .unwrap()
                        .iova;
                    let offset = (iova - rt.fb_base_phys) as usize;
                    rt.stage_composition(sources).unwrap();
                    let n = match kind {
                        StagingKind::Grains | StagingKind::World(_) => {
                            panic!("fixture has no particle buffer")
                        }
                        StagingKind::Source(_) => 16,
                        StagingKind::Vertices => 192,
                    };
                    assert_ne!(&self.arena.0[offset..offset + n], &[0xcc; 192][..n]);
                }
                Phase::Frame(step) => {
                    if step == 11 {
                        // Model result only; this fixture never renders pixels.
                        for p in self.arena.0[..256].chunks_exact_mut(4) {
                            p.copy_from_slice(&[7, 19, 41, 128]);
                        }
                    }
                    self.command();
                }
                Phase::Pixels => {
                    let pixels = self.queue.runtime.composition_pixel_digests().unwrap();
                    assert_eq!(
                        pixels.bgra,
                        <[u8; 32]>::from(Sha256::digest(&self.arena.0[..256]))
                    );
                    self.queue
                        .runtime
                        .virgl_composition
                        .as_mut()
                        .unwrap()
                        .pipeline
                        .retain_readback(7, ordinal, pixels)
                        .unwrap();
                }
                p => panic!("unexpected fixture phase {p:?}"),
            }
        }
        fn ack(&mut self, held: CompositionHeldReceiptV1) {
            let digest = abi::proof::Digest256([held.facts.ordinal as u8; 32]);
            let s = self.queue.runtime.virgl_composition.as_mut().unwrap();
            s.bind_record(held, digest).unwrap();
            s.ack(held, digest).unwrap();
        }
    }

    #[test]
    fn sliced_window_comparison_hashes_each_pixel_once_and_keeps_late_edge_errors() {
        let n = WINDOW_SAMPLE_STEP + 145;
        let under = vec![0xff11_2233u32; n];
        let mut expected = under.clone();
        let mut coverage = vec![0; n];
        expected[0] ^= 1;
        expected[n - 1] ^= 1;
        coverage[n - 1] = 1;
        let mut actual = expected.clone();
        actual[WINDOW_SAMPLE_STEP] += 3;
        actual[n - 1] += 7;
        let mut sample = SampleComparison::default();
        let event = abi::klog2::KlogEventId::DawnWindowComparison;
        let next = core::cell::Cell::new(0);
        for span in [0..137, 137..WINDOW_SAMPLE_STEP, WINDOW_SAMPLE_STEP..n] {
            sample.extend(
                event,
                4,
                2560,
                &under[span.clone()],
                &expected[span.clone()],
                Some(&coverage[span.clone()]),
                |i| {
                    assert_eq!(i, next.get());
                    next.set(i + 1);
                    actual[i]
                },
            );
            assert_eq!(sample.done, span.end);
        }
        let result = sample.finish(event, 7, 4, 2560, 123, Sha256::new(), true);
        let digest = |p: &[u32]| -> [u8; 32] {
            let mut h = Sha256::new();
            for x in p {
                h.update(x.to_le_bytes());
            }
            h.finalize().into()
        };
        assert_eq!(result.pixels as usize, n);
        assert_eq!(result.touched, 2);
        assert_eq!((result.flat_max, result.edge_max), (3, 7));
        assert_eq!(result.cpu, digest(&expected));
        assert_eq!(result.gpu, digest(&actual));
        assert_eq!(
            result.scene,
            <[u8; 32]>::from(Sha256::digest(digest(&under)))
        );
    }

    #[test]
    fn snapshot_preserves_every_texel_across_stride_slabs_and_base_references() {
        let (width, stride, height) = (1976usize, 1991usize, 41usize);
        let mut data = vec![0xfeedu32; stride * height];
        let mut base = vec![0u32; width * height];
        for y in 0..height {
            for x in 0..width {
                let value = match y {
                    0 | 1 => 0x8899,
                    2 | 3 => (x % 64) as u32,
                    4..=15 => 0x5555,
                    _ => (y * stride + x) as u32,
                };
                data[y * stride + x] = value;
                if (x / 64 + y) % 3 == 0 {
                    base[y * width + x] = value;
                }
            }
        }
        let tile = WindowImage::capture(&data, stride, width, height, None).unwrap();
        let before = WindowImage::capture(&base, width, width, height, None).unwrap();
        let result = WindowImage::capture(&data, stride, width, height, Some(&before)).unwrap();
        let flat = data
            .chunks_exact(stride)
            .flat_map(|row| row[..width].iter().copied())
            .collect::<Vec<_>>();
        data.fill(0);
        assert!(result.slabs.len() > 1 && tile.slabs.len() > 1);
        assert!(tile.slabs.iter().map(Vec::len).sum::<usize>() < flat.len());
        for (i, &texel) in flat.iter().enumerate() {
            assert_eq!(texel, result.run(i % width, i / width, Some(&before))[0]);
            assert_eq!(texel, tile.run(i % width, i / width, None)[0]);
        }
        let (mut digest, mut target) = (Sha256::new(), Sha256::new());
        tile.hash_tile(&mut digest, 0, 1999);
        tile.hash_tile(&mut digest, 1999, flat.len());
        hash_pixels(&mut target, &flat);
        assert_eq!(digest.finalize(), target.finalize());
        assert!(WindowImage::capture(&base, width - 1, width, height, None).is_err());
        assert!(WindowImage::capture(&base[..base.len() - 1], width, width, height, None).is_err());
    }

    #[test]
    fn a_window_spanning_two_bands_keeps_overlap_edges_and_the_short_last_row() {
        let mut f = desktop_after_first_frame(virgl_composition::DESKTOP_OUTPUTS[0]);
        let rt = &mut f.queue.runtime;
        rt.fb_w = 512;
        let rows = WINDOW_SAMPLE_STEP / 512;
        rt.fb_h = (rows + 1) as u32;
        let n = WINDOW_SAMPLE_STEP + 512;
        let black = 0xff00_0000;
        let white = 0xffff_ffff;
        let tile = |x, y, h, value| WindowTile {
            quad: WindowQuad {
                rect: [x, y, 2, h],
                ..Default::default()
            },
            texels: WindowImage::capture(&vec![value; 2 * h as usize], 2, 2, h as usize, None)
                .unwrap()
                .into(),
            shared: vec![],
        };
        let mut job = WindowReference {
            base: WindowImage::capture(&vec![black; n], 512, 512, rows + 1, None).unwrap(),
            tiles: vec![
                tile(1, rows as i32 - 1, 2, white),
                tile(2, rows as i32, 1, 0x8000_0000),
            ],
            ..Default::default()
        };
        let mut actual = vec![black; n];
        actual[WINDOW_SAMPLE_STEP - 511..WINDOW_SAMPLE_STEP - 509].fill(white);
        actual[WINDOW_SAMPLE_STEP + 1] = white;
        actual[WINDOW_SAMPLE_STEP + 2] = 0xff7f_7f7f;
        for start in [0, WINDOW_SAMPLE_STEP] {
            rt.reference_window_band(&mut job).unwrap();
            let end = start + job.pixels.len();
            assert!(job.pixels.len() <= WINDOW_SAMPLE_STEP);
            assert_eq!(job.pixels, actual[start..end]);
            assert_eq!(
                job.edges.iter().filter(|&&e| e != 0).count(),
                if start == 0 { 0 } else { 2 }
            );
            job.sample.extend(
                abi::klog2::KlogEventId::DawnWindowComparison,
                1,
                rt.fb_w,
                &job.under,
                &job.pixels,
                Some(&job.edges),
                |i| actual[i],
            );
        }
        assert_eq!(job.sample.done, n);
        assert_eq!(job.sample.touched, 4);
    }

    #[test]
    fn copied_window_sample_can_finish_during_another_frame_but_not_on_another_owner() {
        let mut f = desktop_after_first_frame(virgl_composition::DESKTOP_OUTPUTS[0]);
        let blank = 0xff00_0000;
        let white = 0xffff_ffff;
        let sample = |generation| {
            let mut actual = vec![blank; 64];
            actual[9] = white;
            let mut scene = Sha256::new();
            scene.update(b"Dawn.WindowList.v1");
            Box::new(WindowAudit {
                check: WindowCheck::Windows,
                due: None,
                windows: 1,
                cells: 0,
                shared: [None; MAX_WINDOW_QUADS],
                commits: [None; MAX_WINDOW_QUADS],
                generation,
                ordinal: 1,
                size: (8, 8),
                readback: 30,
                flush: 31,
                reference: WindowReference {
                    base: WindowImage::capture(&[blank; 64], 8, 8, 8, None).unwrap(),
                    actual: WindowImage::capture(&actual, 8, 8, 8, None).unwrap(),
                    scene,
                    tiles: vec![WindowTile {
                        quad: WindowQuad {
                            id: 1,
                            rect: [1, 1, 1, 1],
                            atlas: [4, 5],
                            ..Default::default()
                        },
                        texels: WindowImage::capture(&[white], 1, 1, 1, None)
                            .unwrap()
                            .into(),
                        shared: vec![],
                    }],
                    ..Default::default()
                },
            })
        };
        let owner = f.queue.runtime.lifecycle_generation;
        let mut saved = sample(owner).reference;
        f.queue.runtime.reference_window_band(&mut saved).unwrap();
        assert_eq!(saved.pixels.len(), saved.actual.len);
        for (i, &texel) in saved.pixels.iter().enumerate() {
            assert_eq!(texel, saved.actual.run(i % 8, i / 8, Some(&saved.base))[0]);
        }
        // No window readback was issued in this frame.
        assert_eq!(
            f.queue.runtime.queue_window_audit(sample(owner)),
            Err(Error::Order)
        );
        f.queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .window_audit = Some(sample(owner));
        assert_eq!(f.queue.runtime.poll_window_audit(false), Ok(false));
        assert!(f.queue.runtime.desktop_admits_animation());
        f.begin_frame_with_clock(2, None);
        let rt = &mut f.queue.runtime;
        let session = rt.virgl_composition.as_ref().unwrap();
        let saved = &session.window_audit.as_ref().unwrap().reference;
        assert_eq!(saved.quad, 1);
        assert_eq!(saved.sample.done, 0);
        assert_eq!(session.comparisons.windows, 0);
        assert_eq!(rt.poll_window_audit(false), Ok(true));
        assert_eq!(
            rt.virgl_composition.as_ref().unwrap().comparisons.windows,
            1
        );
        rt.virgl_composition.as_mut().unwrap().window_audit = Some(sample(owner + 1));
        assert_eq!(rt.poll_window_audit(true), Err(Error::Order));
        let mut missing = sample(owner);
        missing.flush = missing.readback;
        rt.virgl_composition.as_mut().unwrap().window_audit = Some(missing);
        assert_eq!(rt.poll_window_audit(true), Err(Error::Order));
    }

    #[test]
    fn desktop_waits_for_the_draw_and_flush_used_entries_without_blocking_the_shell() {
        let mut f = Fixture::with_mode(ObservationMode::DawnDesktop);
        f.queue.runtime.render_path = GpuRenderPathV1::DawnBackdrop;
        f.ready();
        for ordinal in 1..=4 {
            f.begin_frame_with_clock(ordinal, None);
            for _ in 0..35 {
                if matches!(f.phase(), Phase::Ready | Phase::DesktopDraw) {
                    break;
                }
                f.frame_step(ordinal);
            }
        }
        assert_eq!(f.phase(), Phase::DesktopDraw);
        let draw = f.queue.runtime.begin_composition_command().unwrap();
        f.queue.runtime.dawn_flight = Some(DesktopFlight {
            window_audit: None,
            metric: None,
            preparing: false,
            light: [0; 1024],
            submitted_ms: orchestrator::monotonic_ms(),
        });
        f.queue.runtime.dawn_pending_damage = Some(VirtioGpuRect {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        });
        assert!(!f.queue.runtime.desktop_admits_animation());
        let request = *f.queue.req;
        assert_eq!(f.queue.runtime.poll_desktop_flight(false), Ok(false));
        assert_eq!(*f.queue.req, request);
        assert_eq!(f.phase(), Phase::DesktopDraw);
        f.publish(draw, 0);
        assert_eq!(f.queue.runtime.poll_desktop_flight(false), Ok(false));
        let flush = f
            .queue
            .runtime
            .virgl_composition
            .as_ref()
            .unwrap()
            .pipeline
            .pending()
            .unwrap();
        assert_eq!(flush.phase, Phase::Frame(12));
        assert!(flush.fence_id > draw.fence_id);
        f.publish(flush, 0);
        assert_eq!(f.queue.runtime.poll_desktop_flight(false), Ok(true));
        assert_eq!(f.phase(), Phase::Ready);
        assert!(f.queue.runtime.desktop_admits_animation());
        assert!(f.queue.runtime.dawn_pending_damage.is_some());
        assert!(f.queue.runtime.dawn_flight.is_none());
    }

    /// A desktop whose first frame for `output` is complete.
    fn desktop_after_first_frame(output: u32) -> Fixture {
        let mut f = Fixture::with_output(ObservationMode::DawnDesktop, output).unwrap();
        f.queue.runtime.render_path = GpuRenderPathV1::DawnBackdrop;
        f.queue.runtime.resource_id = output;
        f.ready();
        f.begin_frame_with_clock(1, None);
        for _ in 0..35 {
            if f.phase() == Phase::Ready {
                break;
            }
            f.frame_step(1);
        }
        assert_eq!(f.phase(), Phase::Ready);
        f
    }

    #[test]
    fn a_new_output_takes_the_scanout_after_its_first_frame_and_the_old_one_is_released() {
        let [first, second] = virgl_composition::DESKTOP_OUTPUTS;
        // The desktop alone may draw into the second output.
        assert!(matches!(
            Fixture::with_output(ObservationMode::Baseline3, second),
            Err(Error::Identity)
        ));
        assert!(matches!(
            Fixture::with_output(ObservationMode::Interaction12, second),
            Err(Error::Identity)
        ));
        assert!(matches!(
            Fixture::with_output(ObservationMode::DawnDesktop, 2),
            Err(Error::Identity)
        ));
        for (output, retiring) in [(second, first), (first, second)] {
            let mut f = desktop_after_first_frame(output);
            // The fixture's scanout still shows the first output.
            assert_eq!(f.queue.runtime.output_handover_pending(), output != first);
            f.queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .begin_handover(retiring)
                .unwrap();
            let mut seen = Vec::new();
            for step in 0..4 {
                assert_eq!(f.phase(), Phase::Handover(step));
                f.reject_legacy();
                let c = f.command();
                let word =
                    |at: usize| u32::from_le_bytes(c.bytes()[at..at + 4].try_into().unwrap());
                seen.push((word(0), c.bytes().len(), c.context_id));
                match step {
                    // SET_SCANOUT: all of the new output on scanout 0.
                    0 => assert_eq!(
                        [word(24), word(28), word(32), word(36), word(40), word(44)],
                        [0, 0, 8, 8, 0, output]
                    ),
                    // RESOURCE_FLUSH of the frame already drawn.
                    1 => assert_eq!([word(32), word(36), word(40)], [8, 8, output]),
                    _ => assert_eq!(word(24), retiring),
                }
            }
            assert_eq!(
                seen,
                [
                    (0x103, 48, 0),
                    (0x104, 48, 0),
                    (0x107, 32, 0),
                    (0x102, 32, 0)
                ]
            );
            assert_eq!(f.phase(), Phase::Ready);
            // The session goes on with its second frame.
            f.begin_frame_with_clock(2, None);
        }
    }

    /// The device answers GET_DISPLAY_INFO: scanout 0 asks for `mode`.
    fn publish_display_info(f: &mut Fixture, c: virgl_composition::Command, mode: (u32, u32)) {
        let s = f.queue.runtime.controlq_state.submission().unwrap();
        let mut response = VirtioGpuRespDisplayInfo {
            hdr: VirtioGpuCtrlHdr {
                type_: VIRTIO_GPU_RESP_OK_DISPLAY_INFO,
                flags: VIRTIO_GPU_FLAG_FENCE,
                fence_id: c.fence_id,
                ctx_id: c.context_id,
                ..VirtioGpuCtrlHdr::default()
            },
            ..VirtioGpuRespDisplayInfo::default()
        };
        response.pmodes[0].r.width = mode.0;
        response.pmodes[0].r.height = mode.1;
        response.pmodes[0].enabled = 1;
        unsafe {
            ptr::write_volatile(
                f.queue.resp.as_mut_ptr().cast::<VirtioGpuRespDisplayInfo>(),
                response,
            );
            let ring = addr_of_mut!((*f.queue.used).ring).cast::<VirtqUsedElem>();
            ptr::write_volatile(
                ring.add((s.expected_used_idx.wrapping_sub(1) % GPU_QUEUE_SIZE) as usize),
                VirtqUsedElem {
                    id: 0,
                    len: virgl_composition::DISPLAY_INFO_BYTES as u32,
                },
            );
            fence(Ordering::Release);
            ptr::write_volatile(addr_of_mut!((*f.queue.used).idx), s.expected_used_idx);
        }
    }

    #[test]
    fn the_desktop_asks_its_display_between_frames_and_draws_on() {
        assert_eq!(
            virgl_composition::DISPLAY_INFO_BYTES,
            core::mem::size_of::<VirtioGpuRespDisplayInfo>()
        );
        let begin = |f: &mut Fixture| {
            f.queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .begin_display_info()
        };
        let mut f = desktop_after_first_frame(virgl_composition::DESKTOP_OUTPUTS[0]);
        begin(&mut f).unwrap();
        assert_eq!(f.phase(), Phase::DisplayInfo);
        f.reject_legacy();
        let c = f.queue.runtime.begin_composition_command().unwrap();
        assert_eq!(c.bytes().len(), 24);
        assert_eq!(
            u32::from_le_bytes(c.bytes()[..4].try_into().unwrap()),
            0x100
        );
        assert_eq!(c.response_bytes, virgl_composition::DISPLAY_INFO_BYTES);
        assert_eq!(c.context_id, 0);
        publish_display_info(&mut f, c, (1600, 900));
        assert!(matches!(
            f.queue.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        f.queue.runtime.complete_composition_command(c).unwrap();
        assert_eq!(f.phase(), Phase::Ready);
        let answer = unsafe {
            ptr::read_volatile(f.queue.runtime.resp_uva as *const VirtioGpuRespDisplayInfo)
        };
        let first = answer.pmodes[0];
        assert_eq!(
            (first.r.width, first.r.height, first.enabled),
            (1600, 900, 1)
        );
        // The answer is the terminal the next frame retires before it stages.
        assert!(f.queue.runtime.completed_response_is_success());
        f.begin_frame_with_clock(2, None);
        for _ in 0..35 {
            if f.phase() == Phase::Ready {
                break;
            }
            f.frame_step(2);
        }
        assert_eq!(f.phase(), Phase::Ready);

        // An answer of another kind does not complete the question.
        let mut f = desktop_after_first_frame(virgl_composition::DESKTOP_OUTPUTS[0]);
        begin(&mut f).unwrap();
        let c = f.queue.runtime.begin_composition_command().unwrap();
        f.publish(c, 0);
        assert!(!matches!(
            f.queue.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        // Only the desktop asks, and only between frames.
        let mut f = Fixture::new();
        f.ready();
        assert_eq!(begin(&mut f), Err(Error::Order));
        let mut f = Fixture::with_output(
            ObservationMode::DawnDesktop,
            virgl_composition::DESKTOP_OUTPUTS[0],
        )
        .unwrap();
        assert_eq!(begin(&mut f), Err(Error::Order));
    }

    #[test]
    fn a_handover_needs_a_drawn_frame_and_another_output_of_the_desktop() {
        let [first, second] = virgl_composition::DESKTOP_OUTPUTS;
        let handover = |f: &mut Fixture, retiring| {
            f.queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .begin_handover(retiring)
        };
        // Nothing drawn yet.
        let mut f = Fixture::with_output(ObservationMode::DawnDesktop, second).unwrap();
        f.ready();
        assert_eq!(handover(&mut f, first), Err(Error::Order));
        assert_eq!(f.phase(), Phase::Unknown);
        // Its own output, or a resource that is no output.
        for retiring in [second, 3, 0] {
            let mut f = desktop_after_first_frame(second);
            assert_eq!(handover(&mut f, retiring), Err(Error::Order));
            assert_eq!(f.phase(), Phase::Unknown);
            f.reject_legacy();
        }
        // The fixed profiles keep the one output they start with.
        let mut f = Fixture::new();
        f.ready();
        let held = f.frame(1, false);
        f.ack(held);
        assert_eq!(handover(&mut f, second), Err(Error::Order));
    }

    std::thread_local! {
        // The injected flush clock is a plain `fn`, so its call count lives
        // beside it. libtest runs each test on its own thread: a per-thread
        // count keeps parallel tests from resetting or reading each other's.
        static FLUSH_CLOCK_CALLS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    }
    fn flush_clock_calls() -> u64 {
        FLUSH_CLOCK_CALLS.with(core::cell::Cell::get)
    }
    fn reset_flush_clock_calls() {
        FLUSH_CLOCK_CALLS.with(|calls| calls.set(0));
    }
    fn next_flush_clock_call() -> u64 {
        FLUSH_CLOCK_CALLS.with(|calls| {
            let n = calls.get();
            calls.set(n + 1);
            n
        })
    }
    fn sample_flush_clock() -> Option<u64> {
        Some(1000 + next_flush_clock_call())
    }
    fn missing_flush_clock() -> Option<u64> {
        next_flush_clock_call();
        None
    }
    fn at_flush(clock: fn() -> Option<u64>) -> Fixture {
        let mut f = Fixture::with_mode(ObservationMode::Interaction12);
        f.ready();
        f.begin_frame_with_clock(1, Some(clock));
        for _ in 0..20 {
            if f.phase() == Phase::Frame(12) {
                return f;
            }
            f.frame_step(1);
        }
        panic!("bounded flush fixture");
    }

    #[test]
    fn constructor_feature_and_actual_request_transcript_keep_separate_caps() {
        let expected = if cfg!(feature = "mac-graphics-interaction12") {
            ObservationMode::Interaction12
        } else {
            ObservationMode::Baseline3
        };
        assert_eq!(configured_composition_mode_v1(), expected);
        for mode in [ObservationMode::Baseline3, ObservationMode::Interaction12] {
            let mut f = Fixture::with_mode(mode);
            assert_eq!(
                f.queue
                    .runtime
                    .virgl_composition
                    .as_ref()
                    .unwrap()
                    .pipeline
                    .observation_mode(),
                mode
            );
            f.ready();
            let held = f.frame(1, false);
            assert_eq!(held.accepted_flush_clock_ms, None);
            let packets = f
                .queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .requests
                .map(Option::unwrap);
            assert_eq!(
                composition_requests_digest_for_mode_v1(mode, 7, 1, &packets),
                Some(held.ordered_requests_digest)
            );
            assert_eq!(composition_requests_digest_v1(7, 4, &packets), None);
            assert_eq!(
                composition_requests_digest_for_mode_v1(
                    ObservationMode::Baseline3,
                    7,
                    12,
                    &packets
                ),
                None
            );
            assert!(
                composition_requests_digest_for_mode_v1(
                    ObservationMode::Interaction12,
                    7,
                    12,
                    &packets
                )
                .is_some()
            );
            assert_eq!(
                composition_requests_digest_for_mode_v1(
                    ObservationMode::Interaction12,
                    7,
                    13,
                    &packets
                ),
                None
            );
            let s = f.queue.runtime.virgl_composition.as_mut().unwrap();
            let bad = s.begin_frame(
                2,
                [SurfaceInput {
                    identity: CompositionIdentityV1 {
                        owner_id: 1,
                        window_id: 2,
                        surface_id: 3,
                        revision: 1,
                        bgra_digest: Some([1; 32]),
                    },
                    x: 0,
                    y: 0,
                }; 2],
                None,
            );
            assert!(bad.is_err(), "a held frame cannot change mode or restart");
        }
    }
    #[test]
    fn interaction_twelve_actual_queue_transcripts_and_twenty_one_cleanup_remain_owned() {
        reset_flush_clock_calls();
        let mut f = Fixture::with_mode(ObservationMode::Interaction12);
        f.ready();
        for ordinal in 1..=12 {
            let held = f.frame_with_clock(ordinal, false, Some(sample_flush_clock));
            assert_eq!(held.accepted_flush_clock_ms, Some(999 + u64::from(ordinal)));
            assert_eq!(flush_clock_calls(), u64::from(ordinal));
            let flush = held.commands[12].unwrap();
            assert_eq!(flush.queue.command, 0x104);
            assert_eq!(flush.request_bytes, 48);
            let packets = f
                .queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .requests
                .map(Option::unwrap);
            for (packet, receipt) in packets.iter().zip(held.commands) {
                assert_eq!(
                    receipt.unwrap().request_digest,
                    <[u8; 32]>::from(Sha256::digest(&packet.bytes[..packet.len as usize]))
                );
            }
            assert_eq!(
                composition_requests_digest_for_mode_v1(
                    ObservationMode::Interaction12,
                    7,
                    ordinal,
                    &packets
                ),
                Some(held.ordered_requests_digest)
            );
            if ordinal > 3 {
                assert_eq!(composition_requests_digest_v1(7, ordinal, &packets), None);
            }
            f.ack(held);
        }
        let last_flush = f
            .queue
            .runtime
            .virgl_composition
            .as_ref()
            .unwrap()
            .last_ack
            .unwrap()
            .held
            .commands[12]
            .unwrap()
            .queue;
        f.queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .pipeline
            .begin_cleanup()
            .unwrap();
        let mut commands = Vec::new();
        for _ in 0..21 {
            commands.push(f.command());
        }
        let closed = f
            .queue
            .runtime
            .virgl_composition
            .as_ref()
            .unwrap()
            .closed_receipt()
            .unwrap();
        assert_eq!(closed.observation_mode, ObservationMode::Interaction12);
        assert_eq!(closed.completed_frames, 12);
        assert_eq!(commands.len(), 21);
        assert_eq!(closed.cleanup_terminal.queue.command, 0x201);
        assert_eq!(
            closed.cleanup_terminal.queue.fence_id,
            last_flush.fence_id + 21
        );
        assert_eq!(
            closed.cleanup_terminal.queue.used_idx,
            last_flush.used_idx.wrapping_add(21)
        );
        assert_eq!(flush_clock_calls(), 12);
    }
    #[test]
    fn flush_clock_runs_after_acceptance_before_retention_and_never_on_duplicate() {
        reset_flush_clock_calls();
        let mut f = at_flush(sample_flush_clock);
        assert_eq!(flush_clock_calls(), 0);
        assert!(
            f.queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .pipeline
                .frame_facts()
                .unwrap()
                .pixels
                .is_some(),
            "earlier readback has no flush clock sample"
        );
        let c = f.queue.runtime.begin_composition_command().unwrap();
        f.publish(c, 0);
        assert!(matches!(
            f.queue.runtime.poll_controlq_once(),
            GpuControlqObservationV1::Completed { .. }
        ));
        assert_eq!(
            flush_clock_calls(),
            0,
            "poll completion is not the accepted flush frontier"
        );
        f.queue.runtime.complete_composition_command(c).unwrap();
        assert_eq!(flush_clock_calls(), 1);
        assert_eq!(f.phase(), Phase::Held);
        assert!(
            f.queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .held
                .is_none()
        );
        assert_eq!(
            f.queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .accepted_flush_clock_ms,
            Some(1000)
        );
        assert!(f.queue.runtime.complete_composition_command(c).is_err());
        assert_eq!(flush_clock_calls(), 1);
    }
    #[test]
    fn flush_clock_does_not_run_for_pending_short_error_or_wrong_actual_completion() {
        for defect in 0..9 {
            reset_flush_clock_calls();
            let mut f = at_flush(sample_flush_clock);
            let c = f.queue.runtime.begin_composition_command().unwrap();
            if defect != 0 {
                f.publish(
                    c,
                    match defect {
                        1 => 1,
                        2 => 2,
                        3 => 3,
                        _ => 0,
                    },
                );
                unsafe {
                    if defect == 4 {
                        let ring = addr_of_mut!((*f.queue.used).ring).cast::<VirtqUsedElem>();
                        let expected = f
                            .queue
                            .runtime
                            .controlq_state
                            .submission()
                            .unwrap()
                            .expected_used_idx;
                        (*ring.add((expected.wrapping_sub(1) % GPU_QUEUE_SIZE) as usize)).len = 23;
                    }
                    if defect == 5 {
                        *f.queue.resp.as_mut_ptr().cast::<u32>() = 0x1200;
                    }
                }
                let _ = f.queue.runtime.poll_controlq_once();
                if defect == 7 {
                    unsafe {
                        (*f.queue.runtime.desc_uva).len += 4;
                    }
                }
                if defect == 8 {
                    if let GpuControlqStateV1::Completed { transaction, .. } =
                        &mut f.queue.runtime.controlq_state
                    {
                        transaction.notify_receipt = None;
                    }
                }
            }
            let mut actual = c;
            if defect == 6 {
                actual.phase = Phase::Frame(11);
            }
            assert!(
                f.queue
                    .runtime
                    .complete_composition_command(actual)
                    .is_err(),
                "defect {defect}"
            );
            assert_eq!(flush_clock_calls(), 0, "defect {defect}");
            assert_eq!(
                f.queue
                    .runtime
                    .virgl_composition
                    .as_ref()
                    .unwrap()
                    .accepted_flush_clock_ms,
                None
            );
        }
    }
    #[test]
    fn missing_flush_sample_is_consumed_once_and_not_filled_by_readback_or_next_frame() {
        reset_flush_clock_calls();
        let mut f = at_flush(missing_flush_clock);
        f.command();
        assert_eq!(flush_clock_calls(), 1);
        assert!(
            f.queue
                .runtime
                .virgl_composition
                .as_ref()
                .unwrap()
                .flush_clock
                .is_none()
        );
        assert_eq!(f.phase(), Phase::Held);
        let held = f
            .queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .retain_held()
            .unwrap();
        assert_eq!(held.accepted_flush_clock_ms, None);
        assert_eq!(flush_clock_calls(), 1);
        f.ack(held);
        let held2 = f.frame_with_clock(2, false, Some(sample_flush_clock));
        assert_eq!(held2.accepted_flush_clock_ms, Some(1001));
        f.ack(held2);
        let held3 = f.frame(3, false);
        assert_eq!(held3.accepted_flush_clock_ms, None);
        assert_eq!(flush_clock_calls(), 2);
    }
    #[test]
    fn baseline_session_rejects_interaction_clock_before_work() {
        reset_flush_clock_calls();
        let mut f = Fixture::new();
        f.ready();
        let inputs = f.inputs(1).map(|s| SurfaceInput {
            identity: s.identity,
            x: s.x,
            y: s.y,
        });
        let avail = f.queue.runtime.driver_avail_idx;
        let s = f.queue.runtime.virgl_composition.as_mut().unwrap();
        assert_eq!(
            s.begin_frame(1, inputs, Some(sample_flush_clock)),
            Err(Error::Order)
        );
        assert_eq!(f.phase(), Phase::Unknown);
        assert_eq!(f.queue.runtime.driver_avail_idx, avail);
        assert_eq!(flush_clock_calls(), 0);
    }

    #[test]
    fn full_session_excludes_legacy_even_ready_pixels_held_and_after_ack() {
        let mut f = Fixture::new();
        f.reject_legacy();
        f.ready();
        f.reject_legacy();
        let held = f.frame(1, true);
        assert!(held.commands.iter().all(Option::is_some));
        assert_eq!(held.commands[11].unwrap().queue.command, 0x206);
        assert_eq!(held.commands[12].unwrap().queue.command, 0x104);
        assert_eq!(held.facts.draws.iter().flatten().count(), 2);
        f.ack(held);
        assert_eq!(f.phase(), Phase::Ready);
        f.reject_legacy();
    }
    #[test]
    fn exact_typed_pending_and_before_avail_tamper_are_required() {
        for drift in 0..3 {
            let mut f = Fixture::new();
            let fence = f.queue.runtime.next_controlq_fence_id().unwrap();
            let c = f
                .queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .begin(fence)
                .unwrap();
            let request = *f.queue.req;
            let response = *f.queue.resp;
            let mut other = c;
            other.lifecycle_generation += 1;
            assert!(!f.queue.runtime.prepare_composition_controlq_buffers(other));
            assert_eq!(*f.queue.req, request);
            assert_eq!(*f.queue.resp, response);
            assert!(f.queue.runtime.prepare_composition_controlq_buffers(c));
            unsafe {
                let bytes = f.queue.req.as_mut_ptr().cast::<u8>();
                let offset = [0, 8, 24][drift];
                *bytes.add(offset) ^= 1;
            }
            assert!(!f.queue.runtime.begin_controlq_submission_with_fence(
                c.bytes().len() as u32,
                24,
                GpuControlqCompletionModeV1::Synchronous,
                None,
                Some(c.fence_id)
            ));
            assert_eq!(f.queue.runtime.driver_avail_idx, 0);
            assert_eq!(f.phase(), Phase::Unknown);
            f.reject_legacy();
        }
    }
    #[test]
    fn completion_requires_actual_notify_head_used_length_fence_and_context() {
        for drift in 1..=5 {
            let mut f = Fixture::new();
            let c = f.queue.runtime.begin_composition_command().unwrap();
            f.publish(c, drift);
            let _ = f.queue.runtime.poll_controlq_once();
            if drift == 5 {
                if let GpuControlqStateV1::Completed { transaction, .. } =
                    &mut f.queue.runtime.controlq_state
                {
                    transaction.notify_receipt = None;
                }
            }
            assert!(f.queue.runtime.complete_composition_command(c).is_err());
            assert_eq!(f.phase(), Phase::Unknown);
            f.reject_legacy();
        }
    }
    #[test]
    fn request_descriptor_or_bytes_drift_after_used_is_not_retained() {
        for field in 0..2 {
            let mut f = Fixture::new();
            let c = f.queue.runtime.begin_composition_command().unwrap();
            f.publish(c, 0);
            assert!(matches!(
                f.queue.runtime.poll_controlq_once(),
                GpuControlqObservationV1::Completed { .. }
            ));
            unsafe {
                if field == 0 {
                    (*f.queue.runtime.desc_uva).len += 4;
                } else {
                    *f.queue.req.as_mut_ptr().cast::<u8>().add(24) ^= 1;
                }
            }
            assert_eq!(
                f.queue.runtime.complete_composition_command(c),
                Err(Error::Request)
            );
            assert_eq!(f.phase(), Phase::Unknown);
            f.reject_legacy();
        }
    }
    #[test]
    fn fixed_domain_order_length_and_actual_packets_bind_frame_aggregate() {
        let mut f = Fixture::new();
        f.ready();
        let held = f.frame(1, false);
        let packets = f
            .queue
            .runtime
            .virgl_composition
            .as_ref()
            .unwrap()
            .requests
            .map(Option::unwrap);
        for (i, packet) in packets.iter().enumerate() {
            let receipt = held.commands[i].unwrap();
            assert_eq!(receipt.request_bytes, packet.len);
            assert_eq!(
                receipt.request_digest,
                <[u8; 32]>::from(Sha256::digest(&packet.bytes[..packet.len as usize]))
            );
        }
        // Independent canonical byte transcript, including the numeric domain
        // length, version, generation, ordinal, count, and every fixed index.
        let mut transcript = Vec::new();
        let domain = b"Kagiroi.Virgl.FrameRequests\0";
        transcript.extend_from_slice(&(domain.len() as u32).to_le_bytes());
        transcript.extend_from_slice(domain);
        transcript.extend_from_slice(&1u32.to_le_bytes());
        transcript.extend_from_slice(&7u64.to_le_bytes());
        transcript.extend_from_slice(&1u32.to_le_bytes());
        transcript.extend_from_slice(&13u32.to_le_bytes());
        for (index, packet) in packets.iter().enumerate() {
            transcript.extend_from_slice(&(index as u32).to_le_bytes());
            transcript.extend_from_slice(&packet.len.to_le_bytes());
            transcript.extend_from_slice(&packet.bytes[..packet.len as usize]);
        }
        assert_eq!(
            held.ordered_requests_digest,
            <[u8; 32]>::from(Sha256::digest(&transcript))
        );
        for bad in 0..4 {
            let mut other = packets;
            match bad {
                0 => other.swap(7, 10),
                1 => other[1] = other[0],
                2 => other[7].bytes[40] ^= 1,
                _ => other[0].len = 0,
            }
            assert_ne!(
                composition_requests_digest_v1(7, 1, &other),
                Some(held.ordered_requests_digest)
            );
        }
        assert_ne!(
            composition_requests_digest_v1(8, 1, &packets),
            Some(held.ordered_requests_digest)
        );
        assert_ne!(
            composition_requests_digest_v1(7, 2, &packets),
            Some(held.ordered_requests_digest)
        );
    }
    #[test]
    fn source_digest_alpha_and_entire_dma_arena_are_checked_before_copy() {
        for bad in 0..5 {
            let mut f = Fixture::new();
            f.ready();
            let before = f.arena.0;
            let avail = f.queue.runtime.driver_avail_idx;
            let a = f.sources[0].clone();
            let b = f.sources[1].clone();
            let meta = f.inputs(1).map(|s| (s.geometry, s.identity, s.x, s.y));
            let mut sources = core::array::from_fn(|i| CompositionSourceV1 {
                pixels: if i == 0 { &a } else { &b },
                geometry: meta[i].0,
                identity: meta[i].1,
                x: meta[i].2,
                y: meta[i].3,
            });
            match bad {
                0 => sources[0].identity.bgra_digest = Some([8; 32]),
                1 => sources[0].geometry.stride = 12,
                2 => {
                    sources[0].pixels = &f.arena.0[4096..4112];
                    sources[0].identity.bgra_digest =
                        Some(Sha256::digest(sources[0].pixels).into());
                }
                3 => {
                    sources[1].pixels = &a;
                    sources[1].identity.bgra_digest = Some(Sha256::digest(&a).into());
                }
                _ => {
                    sources[0].pixels = &[
                        255, 0, 0, 128, 255, 0, 0, 128, 255, 0, 0, 128, 255, 0, 0, 128,
                    ];
                    sources[0].identity.bgra_digest =
                        Some(Sha256::digest(sources[0].pixels).into());
                }
            }
            // End the fixture's source borrow before mutably entering runtime;
            // only the controlled queue-page negative points into the arena.
            let raw = sources;
            assert!(f.queue.runtime.compose_frame(1, raw).is_err());
            assert_eq!(f.arena.0, before);
            assert_eq!(f.queue.runtime.driver_avail_idx, avail);
            assert_eq!(f.phase(), Phase::Unknown);
        }
    }
    #[test]
    fn bind_and_ack_require_one_exact_record_and_never_unfreeze_on_replay() {
        for bad in 0..5 {
            let mut f = Fixture::new();
            f.ready();
            let held = f.frame(1, false);
            let s = f.queue.runtime.virgl_composition.as_mut().unwrap();
            let digest = abi::proof::Digest256([7; 32]);
            match bad {
                0 => assert!(s.ack(held, digest).is_err()),
                1 => assert!(s.bind_record(held, abi::proof::Digest256([0; 32])).is_err()),
                2 => {
                    s.bind_record(held, digest).unwrap();
                    assert!(s.bind_record(held, digest).is_err());
                }
                3 => {
                    s.bind_record(held, digest).unwrap();
                    assert!(s.ack(held, abi::proof::Digest256([8; 32])).is_err());
                }
                _ => {
                    s.bind_record(held, digest).unwrap();
                    s.ack(held, digest).unwrap();
                    assert!(s.ack(held, digest).is_err());
                }
            }
            assert_eq!(f.phase(), Phase::Unknown);
            f.reject_legacy();
        }
    }
    #[test]
    fn cleanup_needs_released_hold_and_retires_only_owned_objects() {
        let mut blocked = Fixture::new();
        blocked.ready();
        let _ = blocked.frame(1, false);
        assert!(
            blocked
                .queue
                .runtime
                .virgl_composition
                .as_mut()
                .unwrap()
                .pipeline
                .begin_cleanup()
                .is_err()
        );
        assert_eq!(blocked.phase(), Phase::Unknown);
        blocked.reject_legacy();
        let mut f = Fixture::new();
        f.ready();
        for n in 1..=3 {
            let held = f.frame(n, false);
            f.ack(held);
        }
        f.queue
            .runtime
            .virgl_composition
            .as_mut()
            .unwrap()
            .pipeline
            .begin_cleanup()
            .unwrap();
        let mut ops = Vec::new();
        for _ in 0..21 {
            f.reject_legacy();
            let c = f.command();
            ops.push(u32::from_le_bytes(c.bytes()[..4].try_into().unwrap()));
        }
        assert_eq!(f.phase(), Phase::Closed);
        assert_eq!(ops[20], 0x201);
        assert_eq!(&ops[10..14], &[0x203; 4]);
        assert_eq!(&ops[14..17], &[0x107; 3]);
        assert_eq!(&ops[17..20], &[0x102; 3]);
        let s = f.queue.runtime.virgl_composition.as_ref().unwrap();
        assert_eq!(s.closed_receipt().unwrap().completed_frames, 3);
        assert!(!f.queue.runtime.composition_blocks_legacy());
        assert!(f.queue.runtime.prepare_controlq_buffers(
            VirtioGpuCtrlHdr {
                type_: 0x100,
                ..VirtioGpuCtrlHdr::default()
            },
            1024
        ));
    }
    #[test]
    fn unknown_session_moves_with_close_and_quarantine_without_reuse() {
        let mut f = Fixture::new();
        let c = f.queue.runtime.begin_composition_command().unwrap();
        f.queue
            .runtime
            .composition_error::<()>(Error::Response)
            .unwrap_err();
        let mut custody = GpuLifecycleCustodyV1::new();
        custody.controlq = GpuControlqCloseCustodyV1::HandedToRuntime;
        f.queue.runtime.lifecycle_custody = Some(custody);
        assert!(f.queue.runtime.hand_controlq_into_close_custody());
        assert!(f.queue.runtime.virgl_composition.is_none());
        let mut custody = f.queue.runtime.take_quarantine_custody();
        let s = custody.virgl_composition.as_ref().unwrap();
        assert_eq!(s.pipeline.phase(), Phase::Unknown);
        assert_eq!(s.pipeline.pending(), Some(c));
        assert!(custody.close_exact().is_err());
        assert_eq!(custody.close_state, GpuLocalCloseV1::new());
        assert!(custody.virgl_composition.as_ref().unwrap().blocks_legacy());
    }
    #[test]
    fn unowned_fixture_cannot_admit_a_real_session_or_publish_closed_evidence() {
        let mut f = Fixture::new();
        f.queue.runtime.virgl_composition = None;
        let geometry = [CompositionGeometryV1 {
            width: 2,
            height: 2,
            stride: 8,
        }; 2];
        assert_eq!(
            f.queue.runtime.start_composition(geometry),
            Err(Error::Order)
        );
        assert!(f.queue.runtime.virgl_composition.is_none());
        assert_eq!(f.queue.runtime.driver_avail_idx, 0);
        assert!(closed_composition_evidence().is_none());
    }
}

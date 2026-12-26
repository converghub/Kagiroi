/// One animation interval. Device flush totals include every completed desktop
/// flush observed during this interval. Times are elapsed guest counter time.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogDawnAnimationTimingV1 {
    pub start_ticks: u64,
    pub end_ticks: u64,
    pub counter_hz: u64,
    pub drawn: u64,
    pub flush_2d: u64,
    pub flush_virgl: u64,
    pub restore_ticks: u64,
    pub compute_ticks: u64,
    pub raster_ticks: u64,
    pub other_paint_ticks: u64,
    pub compose_us: u64,
    pub present_call_us: u64,
    pub painted_spots: u64,
    /// 1 boot, 2 replay, 3 enter, 4 leave, 5 value motion.
    pub kind: u32,
    pub ran_whole: u32,
}

/// Renderer choice observed by DisplayOS. A fallback choice is diagnostic.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct KlogDawnRendererSelectedV1 {
    pub generation: u64,
    pub backend: u32, // 1 framebuffer, 2 virtio 2D, 3 virtio VirGL
    pub capset: u32,
    pub reason: u32,
    pub fallback: u32,
}
impl KlogDawnRendererSelectedV1 {
    pub const fn backend_name(self) -> &'static str {
        match self.backend {
            1 => "framebuffer",
            2 => "virtio-gpu 2D",
            3 => "virtio-gpu VirGL",
            _ => "unselected",
        }
    }
    pub const fn reason_name(self) -> &'static str {
        match self.reason {
            1 => "software_requested",
            2 => "cpu_2d_profile",
            3 => "virgl_capset_1",
            4 => "display_transport_unavailable",
            5 => "virgl_feature_unavailable",
            6 => "virgl_readback_failed",
            7 => "dma_backing_unavailable",
            8 => "gpu_init_failed",
            9 => "gpu_became_unhealthy",
            10 => "guest_probe_owns_gpu",
            _ => "unselected",
        }
    }
}

/// Published only after accepting the matching desktop flush response.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KlogDawnGpuFrameV1 {
    pub generation: u64,
    pub ordinal: u64,
    pub fence: u64,
    pub completed: u64,
    pub hz: u64,
    pub cpu_ticks: u64,
    pub effect_start_ms: u64,
    pub upload_bytes: u32,
    pub instances: u32,
    pub kind: u32,
    pub sampled: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KlogDawnPixelComparisonV1 {
    pub generation: u64,
    pub ordinal: u64,
    pub readback_fence: u64,
    pub flat_max: u32,
    pub edge_max: u32,
    pub touched: u32,
    pub pixels: u32,
    pub scene: [u8; 32],
    pub gpu: [u8; 32],
    pub cpu: [u8; 32],
}

/// Device-side companion to the existing DawnFrameTimingV1 admission clock.
/// Counts only controlq transfers and SUBMIT_3D requests in a completed frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KlogDawnFrameSubmissionV1 {
    pub generation: u64,
    pub ordinal: u64,
    pub fence: u64,
    pub counter_hz: u64,
    pub scene_ticks: u64,
    pub first_submit: u64,
    pub completed: u64,
    pub uploaded_bytes: u64,
    pub transfers: u32,
    pub submits_3d: u32,
}

/// Wayland configure and buffer commit attached to one live native window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DawnSurfaceCommit {
    pub session: u64,
    pub window_generation: u64,
    pub commit: u64,
    pub client: u32,
    pub surface: u32,
    pub configure_serial: u32,
    pub buffer: u32,
}

impl DawnSurfaceCommit {
    pub fn same_configure(self, other: Self) -> bool {
        self.window_generation == other.window_generation
            && self.session == other.session
            && self.client == other.client
            && self.surface == other.surface
            && self.configure_serial == other.configure_serial
    }
}

/// SHA-256 of top-to-bottom visible BGRA8 pixels. Both fences are responses
/// from the same desktop frame. A protocol-ready event alone cannot emit this.
#[derive(Clone, Copy, Default)]
pub struct KlogDawnSurfaceScanoutV1 {
    pub source: DawnSurfaceCommit,
    pub generation: u64,
    pub ordinal: u64,
    pub readback: u64,
    pub flush: u64,
    pub window: u32,
    pub width: u32,
    pub height: u32,
    pub digest: [u8; 32],
}

/// Device-read-only shared input and the completed GPU sample which consumed it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DawnSharedPageScanout {
    pub generation: u64,
    pub ordinal: u64,
    pub session: u64,
    pub commit: u64,
    pub attach: u64,
    pub transfer: u64,
    pub detach: u64,
    pub readback: u64,
    pub flush: u64,
    pub bytes: u64,
    pub first_mapping: u64,
    pub client: u32,
    pub surface: u32,
    pub buffer: u32,
    pub kind: u32,
    pub segments: u32,
    pub domain: u32,
    pub width: u32,
    pub height: u32,
    pub digest: [u8; 32],
}

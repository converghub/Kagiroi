//! Fixed VirGL texture composition for the existing GPU owner. No allocation,
//! DMA registration, pointer authorization, queue/IRQ effects or proof grants.
//! Wire: pinned virglrenderer d3c970599 / QEMU virtio_gpu.h. BLIT alpha is not
//! implemented by that renderer; premultiplied BGRA uses an explicit draw.
//!
//! The adapter validates actual queue terminals before `complete`, copies only
//! the exact owned staging prefix before `staged`, and verifies actual GPU
//! pixels before `retain_readback`. Host codec tests prove none of those facts.

// The source keeps numbered instructions and inline notes for review.
// Strip the notes and padding at compile time. Only ordinary, terminated
// TGSI is ever sent to the device.
const fn encode_tgsi<const N: usize>(source: &[u8]) -> ([u8; N], usize) {
    let mut bytes = [0; N];
    let (mut at, mut length) = (0, 0);
    while at < source.len() {
        let b = source[at];
        at += 1;
        if b == b'#' {
            while at < source.len() && source[at] != b'\n' {
                at += 1;
            }
        } else if b != b'\r' && !(b == b' ' && length != 0 && bytes[length - 1] == b' ') {
            assert!(b != 0 && b.is_ascii());
            bytes[length] = b;
            length += 1;
        }
    }
    (bytes, length + 1)
}
macro_rules! tgsi {
    ($source:expr) => {{
        const SOURCE_TEXT: &[u8] = $source;
        const ENCODED: ([u8; SOURCE_TEXT.len() + 1], usize) = encode_tgsi(SOURCE_TEXT);
        ENCODED.0.split_at(ENCODED.1).0
    }};
}

#[path = "spatial/daylight.rs"]
pub(crate) mod daylight;
#[path = "spatial/raster.rs"]
pub(crate) mod raster;
#[path = "spatial/scanout.rs"]
mod scanout;
#[path = "virgl_scene.rs"]
mod scene;
#[path = "spatial/world.rs"]
mod world;
pub(crate) use world::Projection;
pub(crate) type WorldStats = world::WorldStats;
pub(crate) const FLIGHT_STEPS: usize = world::FLIGHT_STEPS;

pub(crate) const CAPSET_BYTES: usize = 308;
/// Scene, boot, windows (including shared), grains, fixed pipeline.
pub(crate) const CLEANUP_COMMANDS: usize = world::CLEANUP + 3 + 5 + 13 + 6 + 21;
// Retained probe transcripts use the original fixed-size packet.
pub(crate) const COMMAND_BYTES: usize = 128;
// Fit both the indexed world and its UI resolve in the second queue
// page, after the used ring. The response occupies the first page. A
// ring of 16 entries ends 144 bytes into the page; the rest is ours. The
// busiest frame, both districts under a transition, takes 3876 bytes.
pub(crate) const DESKTOP_COMMAND_BYTES: usize = 4096 - 144;
pub(crate) const VERTEX_BYTES: usize = 192; // two quads, position4 + uv2
pub(crate) const SHADER_CHUNK_BYTES: usize = 72;
pub(crate) const MAX_FRAMES: u32 = 3;
/// The two ids the desktop's output takes in turn. A display that changes
/// size gets its next output under the other id, so the scanout keeps showing
/// the old one until the new one holds a frame. Every other resource of the
/// desktop takes its id from its output's (`dawn_desktop`), so the two sets
/// never meet.
pub(crate) const DESKTOP_OUTPUTS: [u32; 2] = [1, 11];
/// GET_DISPLAY_INFO answers with its header and sixteen scanouts.
pub(crate) const DISPLAY_INFO_BYTES: usize = 24 + 16 * 24;
const OK_DISPLAY_INFO: u32 = 0x1101;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObservationMode {
    Baseline3,
    Interaction12,
    DawnDesktop,
}
impl ObservationMode {
    fn max_frames(self) -> u32 {
        match self {
            Self::Baseline3 => MAX_FRAMES,
            Self::Interaction12 => 12,
            Self::DawnDesktop => u32::MAX,
        }
    }
}
pub(crate) const VERTEX_TGSI: &[u8] = b"VERT\nDCL IN[0]\nDCL IN[1]\nDCL OUT[0], POSITION\nDCL OUT[1], GENERIC[0]\n0: MOV OUT[0], IN[0]\n1: MOV OUT[1], IN[1]\n2: END\n\0";
pub(crate) const FRAGMENT_TGSI: &[u8] = b"FRAG\nDCL IN[0], GENERIC[0], LINEAR\nDCL OUT[0], COLOR\nDCL SAMP[0]\nDCL SVIEW[0], 2D, FLOAT\n0: TEX OUT[0], IN[0], SAMP[0], 2D\n1: END\n\0";

/// Background UVs carry a 2.0 x offset. Filter its light texture on the GPU;
/// the second draw samples the premultiplied UI once at native resolution.
/// A passage uses the same shader for the last quad. The shell vertex
/// supplies z = 1 (lit) or 2 (opaque), w = desktop weight. Normal vertices
/// have only two UV components, so z = 0.
const DAWN_FRAGMENT: &[u8] = tgsi!(include_bytes!("dawn_composite.tgsi"));

const GRAIN_VERTEX: &[u8] = tgsi!(include_bytes!("dawn_grain.vert.tgsi"));
const GRAIN_FRAGMENT: &[u8] = tgsi!(include_bytes!("dawn_grain.frag.tgsi"));
pub(crate) const GRAIN_MAX: usize = 50_000;
pub(crate) const GRAIN_QUAD_BYTES: usize = 18 * 16;
pub(crate) const GRAIN_BYTES: usize = 64;
pub(crate) const GRAIN_BUFFER_BYTES: usize = GRAIN_QUAD_BYTES + GRAIN_MAX * GRAIN_BYTES;
const GRAIN_ELEMENTS: u32 = 0x10a;
const GRAIN_SHADERS: [u32; 2] = [0x10b, 0x10c];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GrainDraw {
    pub count: u32,
    pub uniforms: [u32; 20],
}
impl GrainDraw {
    fn bytes(self) -> Option<u32> {
        self.count
            .checked_mul(GRAIN_BYTES as u32)?
            .checked_add(GRAIN_QUAD_BYTES as u32)
    }
}
#[derive(Clone, Copy)]
struct GrainBuffer {
    id: u32,
    iova: u64,
    bytes: u32,
}

const INK_VERTEX: &[u8] = tgsi!(include_bytes!("dawn_shell.vert.tgsi"));
const INK_FRAGMENT: &[u8] = tgsi!(include_bytes!("dawn_shell.frag.tgsi"));
const INK_SHADERS: [u32; 2] = [0x112, 0x113];
const INK_SURFACE: u32 = 0x114;
const BOOT_VIEW: u32 = 0x110;
const BOOT_SHADER: u32 = 0x111;
const BOOT_FRAGMENT: &[u8] = tgsi!(include_bytes!("dawn_boot.frag.tgsi"));
pub(crate) fn boot_texture_bytes(width: u32, height: u32) -> Option<usize> {
    // The boot table contains seven bounded rows and its clock/title. Keep
    // this smaller than another scanout and fall back on layouts that do not fit.
    (width as usize)
        .checked_mul(height.min(400) as usize)?
        .checked_mul(4)
}
/// The largest scanout the pipeline takes: what one allocation holds beside
/// the control ring's two pages.
pub(crate) const MAX_OUTPUT_BYTES: u32 =
    ((abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 - 2) * 4096) as u32;
/// What each candidate of `dawn_backing_candidates` holds, in its order.
pub(crate) const DAWN_BACKING_NAMES: [&str; 6] = [
    "complete",
    "no-overlay-rows",
    "no-cursor-rows",
    "no-boot-texture",
    "no-atlas",
    "no-grains",
];
// A 2x Files surface includes a 128px margin on each side. Pack two
// 1976x1456 surfaces per shelf independently of the 3840px scanout pitch.
// Only the transfer staging is banded. Both GPU targets, the desktop
// texture and both witness reads keep their full resolution.
const UHD_WINDOW_ROWS: u32 = 3 * 1456;
const UHD_ATLAS: SurfaceGeometry = SurfaceGeometry {
    width: 3968,
    height: UHD_WINDOW_ROWS + 960 + CURSOR_ATLAS_ROWS,
    stride: 3968 * 4,
};
const UHD_UPLOAD_ROWS: u32 = 384;

fn native_uhd(width: u32, height: u32, stride: u32) -> bool {
    !raster::SPLIT && (width, height) == raster::OUTPUT && stride == width * 4
}

fn uhd_resource_pages(width: u32, height: u32, stride: u32) -> Option<usize> {
    let pages = |bytes: u32| (bytes as usize).div_ceil(4096);
    // One light page and one vertex page. The ring lives outside this budget.
    Some(
        2 + GRAIN_BUFFER_BYTES.div_ceil(4096)
            + boot_texture_bytes(width, height)?.div_ceil(4096)
            + pages(stride.checked_mul(UHD_UPLOAD_ROWS)?)
            + pages(UHD_ATLAS.stride * UHD_ATLAS.height),
    )
}

/// Resource pages the desktop renderer asks for beside the scanout staging,
/// most complete first: the desktop texture, a window atlas sized for the
/// output, the vertex pages, the grains, the boot texture, and
/// the atlas' rows for the cursor and for what lies over the windows. Later
/// candidates drop parts from the end.
pub(crate) fn dawn_backing_candidates(
    framebuffer_pages: usize,
    width: u32,
    height: u32,
    stride: u32,
) -> Option<[usize; 6]> {
    let grains = GRAIN_BUFFER_BYTES.div_ceil(4096);
    let two = framebuffer_pages.checked_mul(2)?;
    let complete =
        two.checked_add(2 + grains + boot_texture_bytes(width, height)?.div_ceil(4096))?;
    let rows = |rows: u32| {
        let bytes = (stride as usize).checked_mul(rows as usize)?;
        complete.checked_add(bytes.div_ceil(4096))
    };
    Some([
        if native_uhd(width, height, stride) {
            uhd_resource_pages(width, height, stride)?
        } else {
            rows(full_atlas_extra_rows(width, height))?
        },
        rows(CURSOR_ATLAS_ROWS)?,
        complete,
        two.checked_add(2 + grains)?,
        framebuffer_pages.checked_add(2 + grains)?,
        framebuffer_pages.checked_add(2)?,
    ])
}
#[derive(Clone, Copy)]
pub(crate) struct BootDraw {
    pub shell: [i32; 4],
    pub uniforms: [f32; 48],
}
const WINDOW_VERTEX: &[u8] = tgsi!(include_bytes!("dawn_window.vert.tgsi"));
const WINDOW_FRAGMENT: &[u8] = tgsi!(include_bytes!("dawn_window.frag.tgsi"));
const WINDOW_VIEW: u32 = 0x10d;
const SHARED_VIEW: u32 = 0x116;
/// The frame is drawn here and reaches the scanout in one copy, so a frame
/// that spans several commands never shows half drawn.
const FRAME_SURFACE: u32 = 0x117;
pub(crate) const SHARED_SEGMENTS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SharedView {
    /// Client rectangle in window-local coordinates, excluding decorations.
    pub rect: [i32; 4],
    pub alpha_mode: u32,
    pub slot: usize,
}

pub(crate) struct SharedUpload {
    pub dst: TextureRegion,
    pub stride: u32,
    pub segments: [(u64, u32); SHARED_SEGMENTS],
    pub count: usize,
}

const WINDOW_SHADERS: [u32; 2] = [0x10e, 0x10f];
// Keep the hardware cursor tile addressable alongside a maximized window.
pub(crate) const CURSOR_ATLAS_ROWS: u32 = 64;
/// The atlas' rows beside one framebuffer of windows, the cursor's among
/// them: a dock with its signs grown, the tallest menu and a notice stand
/// there over a window that fills the screen. The largest display has as
/// many as one allocation still holds.
pub(crate) const fn overlay_atlas_rows(height: u32) -> u32 {
    CURSOR_ATLAS_ROWS + if height < 1440 { height } else { 1440 }
}
// A scaled client can occupy almost the entire work area (e.g. Files
// at 1976x1382 on a 2560x1440 desktop). Budget a shelf per such window
// and half a screen of overlays. Native UHD uses the wider atlas above.
fn full_atlas_extra_rows(width: u32, height: u32) -> u32 {
    if (1920..=2560).contains(&width) && (900..=1440).contains(&height) {
        5 * height + height / 2 + CURSOR_ATLAS_ROWS
    } else {
        overlay_atlas_rows(height)
    }
}

/// Reserve space for overlays and the client's pointer, including when the
/// allocator could only provide an older, smaller layout.
pub(crate) fn window_atlas_rows(screen: usize, rows: usize) -> usize {
    if screen == raster::OUTPUT.1 as usize && rows == UHD_ATLAS.height as usize {
        return UHD_WINDOW_ROWS as usize;
    }
    let six = screen.saturating_mul(6);
    if rows.saturating_sub(screen / 2 + CURSOR_ATLAS_ROWS as usize) >= six {
        return six;
    }
    rows.saturating_sub(overlay_atlas_rows(screen as u32) as usize)
        .max(screen.min(rows))
}

pub(crate) const MAX_WINDOW_QUADS: usize = 11;
pub(crate) const SHARED_CURSOR_ID: u16 = u16::MAX - 6;
/// The pointer's own image (`framebuffer::cursor_sprite`), above everything.
pub(crate) const SOFT_CURSOR_ID: u16 = u16::MAX;

/// Only the compositor's own pointer sprite can leave the frame. An
/// imported surface follows its client's contract. The underlying pointer
/// state and the independent cursor plane stay installed for the next input.
pub(crate) fn omit_idle_sprite(
    cinema: bool,
    settled_world: bool,
    overlays: usize,
    recent: bool,
    buttons: u8,
) -> bool {
    cinema && settled_world && overlays == 0 && !recent && buttons == 0
}

pub(crate) const TERMINAL_CELLS_ID: u16 = u16::MAX - 5;
/// The quads of what the pointer carries over the shell (a ghost, a zone
/// or its edges), between the windows and the cursor. Below every other
/// id of the compositor's own, above every window's.
pub(crate) const CARRY_QUAD_IDS: [u16; 6] = [
    u16::MAX - 12,
    u16::MAX - 11,
    u16::MAX - 10,
    u16::MAX - 9,
    u16::MAX - 8,
    u16::MAX - 7,
];
/// How a window is drawn on its way in or out, instead of where it stands.
/// In fixed point, so that two quads compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowPose {
    /// Its size, of its own, in 65536ths.
    scale: [i32; 2],
    /// How far the quad's own top left goes with that, in 256ths of a pixel.
    shift: [i32; 2],
    /// How opaque it is, in 65536ths.
    strength: i32,
}

impl WindowPose {
    const REST: Self = Self {
        scale: [1 << 16; 2],
        shift: [0; 2],
        strength: 1 << 16,
    };

    /// A quad at `rect` that is `scale` as large and `strength` opaque. The
    /// point `about` of the screen, in pixels, goes by `shift` and
    /// everything of the quad with it.
    pub fn new(
        scale: (f32, f32),
        shift: (f32, f32),
        strength: f32,
        about: (f32, f32),
        rect: [i32; 4],
    ) -> Self {
        let fixed = |v: f32, one: i32| (v * one as f32) as i32;
        let goes = |about: f32, at: i32, scale: f32, shift: f32| {
            fixed((about - at as f32) * (1. - scale) + shift, 256)
        };
        Self {
            scale: [fixed(scale.0, 1 << 16), fixed(scale.1, 1 << 16)],
            shift: [
                goes(about.0, rect[0], scale.0, shift.0),
                goes(about.1, rect[1], scale.1, shift.1),
            ],
            strength: fixed(strength.clamp(0., 1.), 1 << 16),
        }
    }

    /// What the vertex program sizes and moves the quad by.
    fn placing(self) -> [u32; 4] {
        [
            self.scale[0] as f32 / 65536.,
            self.scale[1] as f32 / 65536.,
            self.shift[0] as f32 / 256.,
            self.shift[1] as f32 / 256.,
        ]
        .map(f32::to_bits)
    }

    fn strength(self) -> f32 {
        self.strength as f32 / 65536.
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct WindowQuad {
    pub wayland_commit: Option<abi::klog2::DawnSurfaceCommit>,
    // A moving surface may keep its authenticated client pixels, but it
    // cannot witness a presentation until it is actually visible in place.
    pub hold_witness: bool,
    // For a single client plane, its destination relative to the tile,
    // alpha mode and stride. Never retain a client pointer in the atlas.
    pub client_layer: Option<([i32; 4], u32, usize)>,
    pub shared: Option<SharedView>,
    pub id: u16,
    pub rect: [i32; 4],
    pub atlas: [u32; 2],
    pub radius: u32,
    pub cell_row_origin: u32,
    pub server_frame: bool,
    pub focused: bool,
    /// A nine-slice: `[border, w, h]` of the image its tile holds, shown
    /// stretched to `rect` as `ShellCarryImageV1::pixel` shows it (the
    /// corners as they are, the row and column at `border` repeated). A
    /// border of 0: the tile is the whole image, one texel per pixel.
    pub slice: [u32; 3],
    /// `None` for a window that stands still.
    pub pose: Option<WindowPose>,
}

impl WindowQuad {
    pub(crate) fn visible_commit(&self) -> Option<abi::klog2::DawnSurfaceCommit> {
        self.wayland_commit.filter(|_| !self.hold_witness)
    }

    /// An unchanged configure can have many different buffer commits.
    /// A second CPU layer (e.g. the backing of an undersized buffer)
    /// prevents reusing the client's pixels even when the commit matches.
    pub(crate) fn keeps_client(&self, old: &Self) -> bool {
        self.client_layer.is_some()
            && self.wayland_commit.is_some()
            && self.wayland_commit == old.wayland_commit
            && Self {
                rect: [self.rect[0], self.rect[1], old.rect[2], old.rect[3]],
                pose: self.pose,
                hold_witness: self.hold_witness,
                ..*old
            } == *self
    }
}

const OK: u32 = 0x1100;
const BGRA: u32 = 1;
const SURFACE: u32 = 0x100;
const BLEND: u32 = 0x101;
const GRAIN_BLEND: u32 = 0x115;
const RASTER: u32 = 0x102;
const DSA: u32 = 0x103;
const ELEMENTS: u32 = 0x104;
const SAMPLER: u32 = 0x105;
const VIEWS: [u32; 2] = [0x106, 0x107];
const SHADERS: [u32; 2] = [0x108, 0x109];
const OBJECTS: [(u32, u32); 10] = [
    (6, VIEWS[0]),
    (6, VIEWS[1]),
    (7, SAMPLER),
    (5, ELEMENTS),
    (3, DSA),
    (2, RASTER),
    (1, BLEND),
    (8, SURFACE),
    (4, SHADERS[0]),
    (4, SHADERS[1]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Feature,
    Capset,
    Geometry,
    Backing,
    Identity,
    Order,
    Fence,
    Generation,
    Staging,
    Request,
    Response,
    Device(u32),
    Digest,
    Payload,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceGeometry {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl TextureRegion {
    pub fn full(g: SurfaceGeometry) -> Self {
        Self {
            x: 0,
            y: 0,
            width: g.width,
            height: g.height,
        }
    }

    fn fits(self, g: SurfaceGeometry) -> bool {
        self.width != 0
            && self.height != 0
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|end| end <= g.width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|end| end <= g.height)
    }

    pub fn offset(self, stride: u32) -> u64 {
        u64::from(self.y) * u64::from(stride) + u64::from(self.x) * 4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub lifecycle_generation: u64,
    pub context_id: u32,
    pub output_resource: u32,
    pub source_resources: [u32; 2],
    pub vertex_resource: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub output_stride: u32,
    /// Exact existing FB prefix, excluding both controlq pages.
    pub backing_iova: u64,
    pub backing_bytes: u32,
    pub sources: [SurfaceGeometry; 2],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceIdentity {
    pub owner_id: u64,
    pub window_id: u64,
    pub surface_id: u64,
    pub revision: u64,
    /// Only a verified frame may identify surface contents by a pixel digest.
    /// Steady desktop frames bind their texture edits to the revision.
    pub bgra_digest: Option<[u8; 32]>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceInput {
    pub identity: SurfaceIdentity,
    pub x: u32,
    pub y: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagingKind {
    World(u8),
    Grains,
    Source(u8),
    Vertices,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StagingSpec {
    pub generation: u64,
    pub ordinal: u32,
    pub kind: StagingKind,
    pub iova: u64,
    pub bytes: u32,
    pub stride: u32,
    pub identity: Option<SurfaceIdentity>,
    pub region: Option<TextureRegion>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    WorldInit(u8),
    WorldTransfer(u8),
    WorldCopy(u8),
    WorldCleanup(u8),
    SceneInit(u8),
    SceneCleanup(u8),
    BootInit(u8),
    BootTransfer,
    BootCleanup(u8),
    WindowInit(u8),
    WindowTransfer,
    SharedUpload(u8),
    WindowRead(bool),
    WindowPixels(bool),
    WindowDraw(u8),
    WindowCleanup(u8),
    GrainInit(u8),
    GrainTransfer,
    AuditRead(bool),
    AuditPixels(bool),
    AuditDraw,
    GrainCleanup(u8),
    Bootstrap(u8),
    Shader {
        kind: u8,
        offset: usize,
    },
    Ready,
    Staging(StagingKind),
    Frame(u8),
    DesktopDraw,
    InkRead,
    InkPixels,
    Pixels,
    Held,
    /// The scanout moves to this output and the one it showed is released.
    Handover(u8),
    /// The size the display asks for, read between two frames.
    DisplayInfo,
    /// The output is read back for a picture of the screen.
    Picture,
    Cleanup(u8),
    Closed,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Terminal {
    pub fence_id: u64,
    pub used_idx: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelDigests {
    pub rgb: [u8; 32],
    pub bgra: [u8; 32],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameFacts {
    pub ordinal: u32,
    pub inputs: [SurfaceInput; 2],
    pub uploads: [Option<Terminal>; 3],
    pub draws: [Option<Terminal>; 2],
    pub desktop_draw: Option<Terminal>,
    pub readback: Option<Terminal>,
    pub flush: Option<Terminal>,
    pub pixels: Option<PixelDigests>,
}
struct CommandStream {
    words: [u32; (DESKTOP_COMMAND_BYTES - 32) / 4],
    len: usize,
}

impl CommandStream {
    fn new() -> Self {
        Self {
            words: [0; (DESKTOP_COMMAND_BYTES - 32) / 4],
            len: 0,
        }
    }

    fn push(&mut self, opcode: u32, payload: &[u32]) -> Result<(), Error> {
        let end = self
            .len
            .checked_add(1)
            .and_then(|n| n.checked_add(payload.len()))
            .ok_or(Error::Payload)?;
        let dst = self.words.get_mut(self.len..end).ok_or(Error::Payload)?;
        dst[0] = cmd(opcode, 0, payload.len());
        dst[1..].copy_from_slice(payload);
        self.len = end;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    bytes: [u8; DESKTOP_COMMAND_BYTES],
    len: usize,
    pub response_bytes: usize,
    pub response_type: u32,
    pub fence_id: u64,
    pub context_id: u32,
    pub lifecycle_generation: u64,
    pub phase: Phase,
}
impl Command {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
    fn word(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn wide(&mut self, offset: usize, value: u64) {
        self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
}

pub(crate) struct Composition {
    config: Config,
    mode: ObservationMode,
    phase: Phase,
    pending: Option<Command>,
    first_error: Option<Error>,
    last_fence: u64,
    last_used: Option<u16>,
    completed_frames: u32,
    opaque_desktop: bool,
    last_opaque_desktop: Option<bool>,
    boot_texture: Option<GrainBuffer>,
    boot: Option<BootDraw>,
    boot_upload: Option<TextureRegion>,
    atlas: Option<GrainBuffer>,
    window_quads: [WindowQuad; MAX_WINDOW_QUADS],
    num_windows: u8,
    window_change: Option<TextureRegion>,
    shared_created: bool,
    shared_upload: Option<SharedUpload>,
    grain_buffer: Option<GrainBuffer>,
    grain_draw: Option<GrainDraw>,
    upload_grains: bool,
    /// Brushes behind those of `grain_draw`, drawn over everything else.
    trail: u32,
    pub audit: bool,
    pub audit_windows: bool,
    pub audit_ink: bool,
    pub ink: bool,
    pub passage: bool,
    scene: scene::Scene,
    world: world::World,
    observed: scanout::Commands,
    backings: [u64; 3],
    // Only a completed transfer advances the row and frees the DMA slot.
    banded_ui: bool,
    ui_rows_sent: u32,
    desktop_damage: Option<TextureRegion>,
    frame: Option<FrameFacts>,
    prior_inputs: Option<[SurfaceInput; 2]>,
    /// The output the scanout still shows, while `Handover` replaces it.
    retiring_output: Option<u32>,
}
impl Composition {
    pub fn new(config: Config, features: u64, caps: &[u8]) -> Result<Self, Error> {
        Self::with_mode(config, features, caps, ObservationMode::Baseline3)
    }
    /// Closed constructor selected by the trusted immutable interaction profile.
    /// There is no count argument, in-flight mode setter or observation reset.
    pub fn begin_interaction12(config: Config, features: u64, caps: &[u8]) -> Result<Self, Error> {
        Self::with_mode(config, features, caps, ObservationMode::Interaction12)
    }
    pub fn dawn_desktop(
        mut config: Config,
        features: u64,
        caps: &[u8],
        queue_offset: usize,
    ) -> Result<Self, Error> {
        // Resource 1 is the existing scanout. The initial probe owns id 2.
        // Bind every created resource to its own page-aligned subrange of the
        // actual DMA registration. No resource can overlap the ring or scanout.
        let mut cursor = u64::from(config.backing_bytes);
        let mut next_id = config
            .output_resource
            .checked_add(2)
            .ok_or(Error::Identity)?;
        let mut reserve = |bytes: u32| -> Result<(u32, u64), Error> {
            cursor = cursor.checked_add(4095).ok_or(Error::Backing)? & !4095;
            let iova = config
                .backing_iova
                .checked_add(cursor)
                .ok_or(Error::Backing)?;
            cursor = cursor
                .checked_add(u64::from(bytes))
                .filter(|v| *v <= queue_offset as u64)
                .ok_or(Error::Backing)?;
            config
                .backing_iova
                .checked_add(cursor)
                .ok_or(Error::Backing)?;
            let id = next_id;
            next_id = next_id.checked_add(1).ok_or(Error::Identity)?;
            Ok((id, iova))
        };
        let banded_ui = native_uhd(
            config.output_width,
            config.output_height,
            config.output_stride,
        ) && config.sources[1]
            == (SurfaceGeometry {
                width: config.output_width,
                height: config.output_height,
                stride: config.output_stride,
            })
            && config.sources[0]
                .stride
                .checked_mul(config.sources[0].height)
                .is_some_and(|n| n <= 4096)
            && uhd_resource_pages(
                config.output_width,
                config.output_height,
                config.output_stride,
            )
            .and_then(|pages| pages.checked_mul(4096))
            .and_then(|bytes| bytes.checked_add(config.backing_bytes as usize))
            .is_some_and(|end| end <= queue_offset);
        let mut backings = [0; 3];
        for (i, geometry) in config.sources.iter().enumerate() {
            let rows = if i == 1 && banded_ui {
                UHD_UPLOAD_ROWS
            } else {
                geometry.height
            };
            (config.source_resources[i], backings[i]) =
                reserve(geometry.stride.checked_mul(rows).ok_or(Error::Geometry)?)?;
        }
        (config.vertex_resource, backings[2]) = reserve(VERTEX_BYTES as u32)?;
        let mut pipeline = Self::with_mode(config, features, caps, ObservationMode::DawnDesktop)?;
        // Pinned vrend publishes feat_draw_instance in instanceid (bit 8).
        // Its vertex array setup calls glVertexAttribDivisor for the supplied elements.
        // The command uses instanced attributes with ordinary GL_FLOAT formats.
        let features = u32::from_le_bytes(caps[260..264].try_into().map_err(|_| Error::Capset)?);
        let grain_offset = cursor.checked_add(4095).ok_or(Error::Backing)? & !4095;
        let available = (queue_offset as u64).checked_sub(grain_offset).unwrap_or(0);
        if features & (1 << 8 | 1 << 9) != 0 && available >= GRAIN_BUFFER_BYTES as u64 {
            pipeline.grain_buffer = Some(GrainBuffer {
                id: next_id,
                iova: config
                    .backing_iova
                    .checked_add(grain_offset)
                    .ok_or(Error::Backing)?,
                bytes: GRAIN_BUFFER_BYTES as u32,
            });
        }
        let atlas_offset = grain_offset
            .checked_add(GRAIN_BUFFER_BYTES.div_ceil(4096) as u64 * 4096)
            .ok_or(Error::Backing)?;
        let boot_bytes = boot_texture_bytes(config.output_width, config.output_height)
            .ok_or(Error::Backing)? as u64;
        pipeline.banded_ui = banded_ui;
        let atlas_bytes = if banded_ui {
            UHD_ATLAS.stride * UHD_ATLAS.height
        } else {
            [
                full_atlas_extra_rows(config.output_width, config.output_height),
                overlay_atlas_rows(config.output_height),
                CURSOR_ATLAS_ROWS,
            ]
            .into_iter()
            .filter_map(|rows| {
                let extra = config.output_stride.checked_mul(rows)?;
                config.backing_bytes.checked_add(extra)
            })
            .find(|bytes| {
                atlas_offset
                    .checked_add(u64::from(*bytes).div_ceil(4096) * 4096)
                    .and_then(|end| end.checked_add(boot_bytes))
                    .is_some_and(|end| end <= queue_offset as u64)
            })
            .unwrap_or(config.backing_bytes)
        };
        if atlas_offset
            .checked_add(u64::from(atlas_bytes))
            .is_some_and(|end| end <= queue_offset as u64)
        {
            pipeline.atlas = Some(GrainBuffer {
                id: next_id.checked_add(1).ok_or(Error::Identity)?,
                iova: config
                    .backing_iova
                    .checked_add(atlas_offset)
                    .ok_or(Error::Backing)?,
                bytes: atlas_bytes,
            });
        }
        if let Some(atlas) = pipeline.atlas {
            let offset =
                atlas.iova - config.backing_iova + u64::from(atlas.bytes).div_ceil(4096) * 4096;
            let bytes = boot_texture_bytes(config.output_width, config.output_height)
                .ok_or(Error::Backing)?;
            if offset
                .checked_add(bytes as u64)
                .is_some_and(|end| end <= queue_offset as u64)
            {
                pipeline.boot_texture = Some(GrainBuffer {
                    id: atlas.id.checked_add(1).ok_or(Error::Identity)?,
                    iova: config
                        .backing_iova
                        .checked_add(offset)
                        .ok_or(Error::Backing)?,
                    bytes: bytes as u32,
                });
            }
        }
        pipeline.backings = backings;
        if pipeline.grain_buffer.is_some() && pipeline.boot_texture.is_some() {
            pipeline.scene = scene::Scene::for_display(config.output_width, config.output_height);
            pipeline.world = world::World::for_device(caps);
        }
        Ok(pipeline)
    }

    pub fn next_desktop_frame(&self) -> Result<u32, Error> {
        if self.mode != ObservationMode::DawnDesktop || self.phase != Phase::Ready {
            return Err(Error::Order);
        }
        self.completed_frames.checked_add(1).ok_or(Error::Order)
    }

    pub fn desktop_material(&mut self, opaque: bool) -> Result<Option<SurfaceInput>, Error> {
        self.next_desktop_frame()?;
        self.opaque_desktop = opaque;
        Ok(self.prior_inputs.map(|inputs| inputs[1]))
    }

    pub fn set_desktop_damage(&mut self, region: Option<TextureRegion>) -> Result<(), Error> {
        self.next_desktop_frame()?;
        if region.is_some_and(|r| !r.fits(self.config.sources[1])) {
            return self.fail(Error::Geometry);
        }
        self.desktop_damage = region;
        Ok(())
    }

    pub fn boot_backing(&self) -> Option<(u64, u32)> {
        self.boot_texture.map(|b| (b.iova, b.bytes))
    }
    pub fn set_boot(
        &mut self,
        draw: Option<BootDraw>,
        upload: Option<TextureRegion>,
    ) -> Result<(), Error> {
        let ordinal = self.next_desktop_frame()?;
        if draw.is_some() && (self.pixel_witness_required(ordinal) || self.boot_texture.is_none()) {
            return Err(Error::Order);
        }
        if upload.is_some_and(|r| !r.fits(self.boot_geometry())) {
            return Err(Error::Geometry);
        }
        self.boot = draw;
        self.boot_upload = upload;
        Ok(())
    }
    fn boot_geometry(&self) -> SurfaceGeometry {
        SurfaceGeometry {
            width: self.config.output_width,
            height: self.config.output_height.min(400),
            stride: self.config.output_stride,
        }
    }
    pub fn atlas_geometry(&self) -> Option<SurfaceGeometry> {
        if self.banded_ui {
            return self.atlas.map(|_| UHD_ATLAS);
        }
        Some(SurfaceGeometry {
            width: self.config.output_width,
            height: self.atlas?.bytes.checked_div(self.config.output_stride)?,
            stride: self.config.output_stride,
        })
    }
    pub fn atlas_backing(&self) -> Option<(u64, u32)> {
        self.atlas.map(|b| (b.iova, b.bytes))
    }
    pub fn windows(&self) -> &[WindowQuad] {
        &self.window_quads[..self.num_windows as usize]
    }
    pub fn set_windows(
        &mut self,
        quads: &[WindowQuad],
        change: Option<TextureRegion>,
    ) -> Result<(), Error> {
        let ordinal = self.next_desktop_frame()?;
        if self.atlas.is_none()
            || self.pixel_witness_required(ordinal)
            || quads.len() > MAX_WINDOW_QUADS
        {
            return Err(Error::Order);
        }
        let g = self.atlas_geometry().ok_or(Error::Backing)?;
        if change.is_some_and(|r| !r.fits(g))
            || quads.iter().any(|q| {
                // Stretched zones need only their own nine-slice tile on
                // the last shelf. Keep both borders and the center texel.
                let [border, tw, th] = q.slice;
                let (width, height) = if border == 0 {
                    (q.rect[2] as u32, q.rect[3] as u32)
                } else {
                    if q.shared.is_some()
                        || border.saturating_mul(2) >= tw.min(th)
                        || tw > q.rect[2] as u32
                        || th > q.rect[3] as u32
                    {
                        return true;
                    }
                    (tw, th)
                };
                q.shared.is_some_and(|view| {
                    let [x, y, w, h] = view.rect;
                    view.slot > MAX_WINDOW_QUADS
                        || view.alpha_mode > 2
                        || !self.shared_created
                        || (view.slot == MAX_WINDOW_QUADS) != (q.id == SHARED_CURSOR_ID)
                        || x < 0
                        || y < 0
                        || w <= 0
                        || h <= 0
                        || x.checked_add(w).is_none_or(|end| end > q.rect[2])
                        || y.checked_add(h).is_none_or(|end| end > q.rect[3])
                }) || q.rect[2] <= 0
                    || q.rect[3] <= 0
                    || q.atlas[0].checked_add(width).is_none_or(|v| v > g.width)
                    || q.atlas[1].checked_add(height).is_none_or(|v| v > g.height)
            })
        {
            return Err(Error::Geometry);
        }
        self.window_quads[..quads.len()].copy_from_slice(quads);
        self.num_windows = quads.len() as u8;
        if let Some(r) = change {
            self.window_change = Some(self.window_change.map_or(r, |old| {
                let x = r.x.min(old.x);
                let y = r.y.min(old.y);
                TextureRegion {
                    x,
                    y,
                    width: (r.x + r.width).max(old.x + old.width) - x,
                    height: (r.y + r.height).max(old.y + old.height) - y,
                }
            }));
        }
        Ok(())
    }
    pub fn compared_ink(&mut self) -> Result<(), Error> {
        if self.phase != Phase::InkPixels || !self.audit_ink {
            return self.fail(Error::Order);
        }
        // The entire sampled frame belongs on scanout. Changing the flag
        // here would make subsequent stages skip up to two undrawn windows
        // and copy the previous offscreen frame over the comparison.
        self.phase = self.after_ink();
        Ok(())
    }
    fn after_desktop(&self) -> Phase {
        if self.audit_ink {
            Phase::InkRead
        } else {
            self.after_ink()
        }
    }
    fn after_ink(&self) -> Phase {
        if self.audit_windows {
            Phase::WindowRead(false)
        } else if self.num_windows > self.inline_windows() {
            Phase::WindowDraw(self.inline_windows())
        } else {
            Phase::Frame(12)
        }
    }
    pub fn retained_light(&self) -> Option<SurfaceInput> {
        self.prior_inputs.map(|inputs| inputs[0])
    }
    fn first_upload(&self) -> Phase {
        if self.upload_grains || self.trail > 0 {
            Phase::Staging(StagingKind::Grains)
        } else {
            self.first_texture()
        }
    }
    fn first_texture(&self) -> Phase {
        let retained = self.prior_inputs.zip(self.frame.as_ref());
        let Some((old, frame)) = retained.filter(|(_, f)| !self.pixel_witness_required(f.ordinal))
        else {
            return Phase::Staging(StagingKind::Source(0));
        };
        if old[0] != frame.inputs[0] {
            return Phase::Staging(StagingKind::Source(0));
        }
        if old[1] != frame.inputs[1] {
            return Phase::Staging(StagingKind::Source(1));
        }
        if self.last_opaque_desktop == Some(self.opaque_desktop) {
            Phase::DesktopDraw
        } else {
            Phase::Staging(StagingKind::Vertices)
        }
    }
    pub fn grain_capacity(&self) -> usize {
        self.grain_buffer.map_or(0, |buffer| {
            (buffer.bytes as usize - GRAIN_QUAD_BYTES) / GRAIN_BYTES
        })
    }
    pub fn set_grain_draw(&mut self, draw: Option<GrainDraw>, upload: bool) -> Result<(), Error> {
        let ordinal = self.next_desktop_frame()?;
        if let Some(g) = draw
            && (self.pixel_witness_required(ordinal)
                || g.count == 0
                || g.count as usize > self.grain_capacity())
        {
            return self.fail(Error::Geometry);
        }
        self.grain_draw = draw;
        self.upload_grains = upload && draw.is_some();
        self.trail = 0;
        Ok(())
    }
    /// The frame's trail: so many brushes right behind the shell's list,
    /// which lie over its windows too. They are new in every frame, and go
    /// to the device alone as long as the list stays.
    pub fn set_trail(&mut self, count: u32) -> Result<(), Error> {
        self.next_desktop_frame()?;
        let fits = self.grain_draw.is_some_and(|draw| {
            draw.count
                .checked_add(count)
                .is_some_and(|n| n as usize <= self.grain_capacity())
        });
        if count > 0 && !(fits && self.ink && !self.passage && !self.audit_ink) {
            return self.fail(Error::Geometry);
        }
        self.trail = count;
        Ok(())
    }
    /// Where the brushes the device gets for this frame begin in their
    /// buffer, and how many bytes they are: the list with the trail behind
    /// it, or the trail alone.
    fn grain_span(&self) -> Option<(u32, u32)> {
        let draw = self.grain_draw?;
        let count = draw.count.checked_add(self.trail)?;
        let end = GrainDraw { count, ..draw }.bytes()?;
        let from = if self.upload_grains { 0 } else { draw.bytes()? };
        Some((from, end.checked_sub(from).filter(|n| *n > 0)?))
    }
    /// Whether the list itself goes to the device in this frame.
    pub fn uploads_list(&self) -> bool {
        self.upload_grains
    }

    pub fn pixel_witness_required(&self, ordinal: u32) -> bool {
        self.mode != ObservationMode::DawnDesktop || ordinal <= MAX_FRAMES
    }

    fn with_mode(
        config: Config,
        features: u64,
        caps: &[u8],
        mode: ObservationMode,
    ) -> Result<Self, Error> {
        if features & 1 == 0 {
            return Err(Error::Feature);
        }
        let word = |offset| u32::from_le_bytes(caps[offset..offset + 4].try_into().unwrap());
        if caps.len() != CAPSET_BYTES {
            return Err(Error::Capset);
        }
        if word(0) != 1
            || word(4) & 2 == 0
            || word(68) & 2 == 0
            || word(264) < 130
            || word(280) == 0
            || word(288) & (1 << 5) == 0
            || word(300) == 0
        {
            return Err(Error::Capset);
        }
        // Capset1 vertexbuffer masks advertise optional formats. The pinned
        // renderer decodes standard F32x4/F32x2 elements directly as GL_FLOAT;
        // it does not advertise basic format29/31 in that optional mask.
        let ids = [
            config.output_resource,
            config.source_resources[0],
            config.source_resources[1],
            config.vertex_resource,
        ];
        if config.lifecycle_generation == 0
            || config.context_id == 0
            || !(config.output_resource == DESKTOP_OUTPUTS[0]
                || mode == ObservationMode::DawnDesktop
                    && config.output_resource == DESKTOP_OUTPUTS[1])
            || ids.iter().any(|id| *id == 0)
            || ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id))
        {
            return Err(Error::Identity);
        }
        let bytes = config
            .output_stride
            .checked_mul(config.output_height)
            .ok_or(Error::Geometry)?;
        if config.output_width == 0 || config.output_height == 0
            || config.output_stride % 4 != 0
            // Fixed pipeline uses one exact tight resource/scanout geometry.
            // A separate visible/resource width must be a new explicit contract.
            || config.output_width.checked_mul(4) != Some(config.output_stride)
            || bytes != config.backing_bytes
        {
            return Err(Error::Geometry);
        }
        if config.backing_iova == 0
            || config.backing_iova & 4095 != 0
            || bytes < VERTEX_BYTES as u32
            || bytes > MAX_OUTPUT_BYTES
            || config.backing_iova.checked_add(u64::from(bytes)).is_none()
        {
            return Err(Error::Backing);
        }
        for source in config.sources {
            if source.width == 0
                || source.height == 0
                || source.stride % 4 != 0
                || source.width > config.output_width
                || source.height > config.output_height
                || source
                    .width
                    .checked_mul(4)
                    .is_none_or(|row| row > source.stride)
                || source
                    .stride
                    .checked_mul(source.height)
                    .is_none_or(|n| n > bytes)
            {
                return Err(Error::Geometry);
            }
        }
        Ok(Self {
            config,
            mode,
            phase: Phase::Bootstrap(0),
            pending: None,
            first_error: None,
            last_fence: 0,
            last_used: None,
            completed_frames: 0,
            opaque_desktop: false,
            last_opaque_desktop: None,
            boot_texture: None,
            boot: None,
            boot_upload: None,
            atlas: None,
            window_quads: [WindowQuad::default(); MAX_WINDOW_QUADS],
            num_windows: 0,
            window_change: None,
            shared_created: false,
            shared_upload: None,
            grain_buffer: None,
            grain_draw: None,
            upload_grains: false,
            trail: 0,
            audit: false,
            audit_windows: false,
            audit_ink: false,
            ink: false,
            passage: false,
            scene: scene::Scene::default(),
            world: world::World::default(),
            observed: scanout::Commands::default(),
            backings: [config.backing_iova; 3],
            banded_ui: false,
            ui_rows_sent: 0,
            desktop_damage: None,
            frame: None,
            prior_inputs: None,
            retiring_output: None,
        })
    }
    pub fn observation_mode(&self) -> ObservationMode {
        self.mode
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn pending(&self) -> Option<Command> {
        self.pending
    }
    pub fn first_error(&self) -> Option<Error> {
        self.first_error
    }
    pub fn config(&self) -> Config {
        self.config
    }
    pub fn frame_facts(&self) -> Option<FrameFacts> {
        self.frame
    }
    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.first_error.get_or_insert(error);
        self.observed = scanout::Commands::default();
        self.phase = Phase::Unknown;
        Err(error)
    }
    pub fn invalidate(&mut self, error: Error) {
        let _: Result<(), Error> = self.fail(error);
    }
    pub fn begin_frame(&mut self, ordinal: u32, inputs: [SurfaceInput; 2]) -> Result<(), Error> {
        if self.phase != Phase::Ready
            || self.pending.is_some()
            || ordinal != self.completed_frames.checked_add(1).ok_or(Error::Order)?
            || ordinal > self.mode.max_frames()
        {
            return self.fail(Error::Order);
        }
        for (i, input) in inputs.iter().enumerate() {
            let identity = input.identity;
            let source = self.config.sources[i];
            if identity.owner_id == 0
                || identity.window_id == 0
                || identity.surface_id == 0
                || identity.revision == 0
                || identity.bgra_digest == Some([0; 32])
                || (identity.bgra_digest.is_none() && self.pixel_witness_required(ordinal))
                || input
                    .x
                    .checked_add(source.width)
                    .is_none_or(|v| v > self.config.output_width)
                || input
                    .y
                    .checked_add(source.height)
                    .is_none_or(|v| v > self.config.output_height)
            {
                return self.fail(Error::Identity);
            }
            if let Some(prior) = self.prior_inputs {
                let prior = prior[i].identity;
                if identity.owner_id != prior.owner_id
                    || identity.window_id != prior.window_id
                    || identity.surface_id != prior.surface_id
                    || identity.revision < prior.revision
                    || identity.revision == prior.revision
                        && identity.bgra_digest != prior.bgra_digest
                {
                    return self.fail(Error::Identity);
                }
            }
        }
        if inputs[0].identity.window_id == inputs[1].identity.window_id
            || inputs[0].identity.owner_id == inputs[1].identity.owner_id
                && inputs[0].identity.surface_id == inputs[1].identity.surface_id
        {
            return self.fail(Error::Identity);
        }
        self.frame = Some(FrameFacts {
            ordinal,
            inputs,
            uploads: [None; 3],
            draws: [None; 2],
            desktop_draw: None,
            readback: None,
            flush: None,
            pixels: None,
        });
        self.phase = if self.needs_scene_target() {
            Phase::SceneInit(0)
        } else {
            self.prepare_world()
        };
        Ok(())
    }
    fn first_transfer(&self) -> Phase {
        if self.boot_upload.is_some() {
            Phase::BootTransfer
        } else if self.window_change.is_some() {
            Phase::WindowTransfer
        } else {
            self.first_upload()
        }
    }
    // Narrow updates can still travel in one command. Pack only changed
    // columns at offset zero. The second result marks the last band.
    fn ui_band(&self) -> Option<(TextureRegion, bool)> {
        if !self.banded_ui {
            return None;
        }
        let g = self.config.sources[1];
        let region = if self.frame?.inputs[1].identity.bgra_digest.is_some() {
            TextureRegion::full(g)
        } else {
            self.desktop_damage.unwrap_or(TextureRegion::full(g))
        };
        let capacity = g.width * UHD_UPLOAD_ROWS / region.width;
        let left = region.height - self.ui_rows_sent;
        Some((
            TextureRegion {
                y: region.y + self.ui_rows_sent,
                height: left.min(capacity),
                ..region
            },
            left <= capacity,
        ))
    }
    pub fn staging(&self) -> Option<StagingSpec> {
        let Phase::Staging(kind) = self.phase else {
            return None;
        };
        let frame = self.frame?;
        if kind == StagingKind::Source(1)
            && let Some((region, _)) = self.ui_band()
        {
            return Some(StagingSpec {
                generation: self.config.lifecycle_generation,
                ordinal: frame.ordinal,
                kind,
                iova: self.backings[1],
                bytes: region.width * region.height * 4,
                stride: region.width * 4,
                identity: Some(frame.inputs[1].identity),
                region: Some(region),
            });
        }
        let (bytes, stride, identity) = match kind {
            StagingKind::World(id) => (self.block_size(id)?, 0, None),
            StagingKind::Grains => (self.grain_span()?.1, 0, None),
            StagingKind::Source(i) => {
                let source = *self.config.sources.get(i as usize)?;
                (
                    source.stride.checked_mul(source.height)?,
                    source.stride,
                    Some(frame.inputs[i as usize].identity),
                )
            }
            StagingKind::Vertices => (VERTEX_BYTES as u32, VERTEX_BYTES as u32, None),
        };
        Some(StagingSpec {
            generation: self.config.lifecycle_generation,
            ordinal: frame.ordinal,
            kind,
            iova: match kind {
                StagingKind::Grains => self
                    .grain_buffer?
                    .iova
                    .checked_add(self.grain_span()?.0.into())?,
                StagingKind::World(_) => self.grain_buffer?.iova,
                StagingKind::Source(i) => self.backings[i as usize],
                StagingKind::Vertices => self.backings[2],
            },
            bytes,
            stride,
            identity,
            region: if kind == StagingKind::Source(1)
                && frame.inputs[1].identity.bgra_digest.is_none()
            {
                self.desktop_damage
            } else {
                None
            },
        })
    }
    pub fn packs_ui_band(&self) -> bool {
        self.banded_ui && self.phase == Phase::Staging(StagingKind::Source(1))
    }
    /// The owner has copied/hashed the exact owned data into this staging range.
    pub fn staged(&mut self, spec: StagingSpec) -> Result<(), Error> {
        if self.pending.is_some() || self.staging() != Some(spec) {
            return self.fail(Error::Staging);
        }
        if spec.kind == StagingKind::Grains {
            self.phase = Phase::GrainTransfer;
            return Ok(());
        }
        if let StagingKind::World(id) = spec.kind {
            self.phase = Phase::WorldTransfer(id);
            return Ok(());
        }
        self.phase = Phase::Frame(match spec.kind {
            StagingKind::Source(0) => 0,
            StagingKind::Source(1) => 1,
            StagingKind::Vertices => 2,
            _ => return self.fail(Error::Staging),
        });
        Ok(())
    }
    /// Exact fixed quad data; source raster pixels are never CPU-composited.
    pub fn vertex_bytes(&self) -> Option<[u8; VERTEX_BYTES]> {
        if self.phase != Phase::Staging(StagingKind::Vertices) {
            return None;
        }
        let inputs = self.frame?.inputs;
        let mut bytes = [0; VERTEX_BYTES];
        for (i, input) in inputs.iter().enumerate() {
            let source = self.config.sources[i];
            let background = self.mode == ObservationMode::DawnDesktop && i == 0;
            let (w, h) = if background {
                (self.config.output_width, self.config.output_height)
            } else {
                (source.width, source.height)
            };
            for (v, (dx, dy, u, tv)) in [
                // Pinned Y_0_TOP upload/readback invert rows. With a positive
                // viewport, both the GUI top and uploaded texture top use +Y.
                (0, 0, 0., 1.),
                (w, 0, 1., 1.),
                (0, h, 0., 0.),
                (w, h, 1., 0.),
            ]
            .into_iter()
            .enumerate()
            {
                let values = [
                    2. * (input.x + dx) as f32 / self.config.output_width as f32 - 1.,
                    1. - 2. * (input.y + dy) as f32 / self.config.output_height as f32,
                    0.,
                    1.,
                    if background {
                        u + 2.0
                    } else if self.opaque_desktop {
                        u - 2.0
                    } else {
                        u
                    },
                    tv,
                ];
                for (j, value) in values.into_iter().enumerate() {
                    let off = i * 96 + v * 24 + j * 4;
                    bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        Some(bytes)
    }
    fn control(&self, op: u32, len: usize, context: bool, fence_id: u64) -> Command {
        let mut c = Command {
            bytes: [0; DESKTOP_COMMAND_BYTES],
            len,
            response_bytes: 24,
            response_type: OK,
            fence_id,
            context_id: if context { self.config.context_id } else { 0 },
            lifecycle_generation: self.config.lifecycle_generation,
            phase: self.phase,
        };
        c.word(0, op);
        c.word(4, 1);
        c.wide(8, fence_id);
        c.word(16, c.context_id);
        c
    }
    fn resource_op(&self, op: u32, id: u32, fence_id: u64) -> Command {
        let mut c = self.control(op, 32, matches!(op, 0x202 | 0x203), fence_id);
        c.word(24, id);
        c
    }
    fn create_resource(
        &self,
        id: u32,
        geometry: SurfaceGeometry,
        vertex: bool,
        fence: u64,
    ) -> Command {
        let mut c = self.control(0x204, 72, false, fence);
        for (i, value) in [
            id,
            if vertex { 0 } else { 2 },
            if vertex { 0 } else { BGRA },
            if vertex {
                1 << 4
            } else if self.mode == ObservationMode::DawnDesktop
                && (id == self.config.source_resources[1] || self.frame_resource() == Ok(id))
            {
                (1 << 3) | (1 << 1)
            } else {
                1 << 3
            },
            geometry.width,
            geometry.height,
            1,
            1,
            0,
            0,
            u32::from(!vertex),
            0,
        ]
        .into_iter()
        .enumerate()
        {
            c.word(24 + i * 4, value);
        }
        c
    }
    fn attach_backing(&self, id: u32, iova: u64, bytes: u32, fence: u64) -> Command {
        let mut c = self.control(0x106, 48, false, fence);
        c.word(24, id);
        c.word(28, 1);
        c.wide(32, iova);
        c.word(40, bytes);
        c
    }
    fn transfer(
        &self,
        op: u32,
        id: u32,
        width: u32,
        height: u32,
        stride: u32,
        fence: u64,
    ) -> Command {
        let mut c = self.control(op, 72, true, fence);
        c.word(36, width);
        c.word(40, height);
        c.word(44, 1);
        c.word(56, id);
        c.word(64, stride);
        c.word(68, stride * height);
        c
    }
    fn submit(&self, words: &[u32], fence: u64) -> Result<Command, Error> {
        let capacity = if matches!(
            self.phase,
            Phase::DesktopDraw
                | Phase::AuditDraw
                | Phase::WindowDraw(_)
                | Phase::WorldInit(_)
                | Phase::WorldCleanup(_)
        ) || matches!(
            self.phase,
            Phase::Shader {
                kind: 2..=world::LAST,
                ..
            }
        ) {
            DESKTOP_COMMAND_BYTES
        } else {
            COMMAND_BYTES
        };
        if words.is_empty() || words.len() > (capacity - 32) / 4 {
            return Err(Error::Payload);
        }
        let mut c = self.control(0x207, 32 + words.len() * 4, true, fence);
        c.word(24, words.len() as u32 * 4);
        for (i, word) in words.iter().enumerate() {
            c.word(32 + i * 4, *word);
        }
        Ok(c)
    }
    fn shader_text(&self, kind: u8) -> Result<&'static [u8], Error> {
        match kind {
            world::FIRST..=world::LAST if self.world.available() => world::source(kind),
            7 if self.boot_texture.is_some() => Ok(BOOT_FRAGMENT),
            8 if self.boot_texture.is_some() => Ok(INK_VERTEX),
            9 if self.boot_texture.is_some() => Ok(INK_FRAGMENT),
            0 => Ok(VERTEX_TGSI),
            1 if self.mode == ObservationMode::DawnDesktop => Ok(DAWN_FRAGMENT),
            1 => Ok(FRAGMENT_TGSI),
            2 if self.grain_buffer.is_some() => Ok(GRAIN_VERTEX),
            3 if self.grain_buffer.is_some() => Ok(GRAIN_FRAGMENT),
            4 if self.atlas.is_some() => Ok(WINDOW_VERTEX),
            5 if self.atlas.is_some() => Ok(WINDOW_FRAGMENT),
            _ => Err(Error::Payload),
        }
    }
    fn shader_chunk(kind: u8) -> usize {
        match kind {
            0 | 1 => SHADER_CHUNK_BYTES,
            world::FIRST..=world::LAST => world::PROGRAM_CHUNK,
            _ => 512 - 32 - 24,
        }
    }
    fn shader(&self, kind: u8, offset: usize, fence: u64) -> Result<Command, Error> {
        let text = self.shader_text(kind)?;
        let total = (text.len() + 3) & !3;
        if offset >= total || offset % 4 != 0 {
            return Err(Error::Payload);
        }
        let chunk = Self::shader_chunk(kind);
        let count = (total - offset).min(chunk);
        let mut words = [0; (DESKTOP_COMMAND_BYTES - 32) / 4];
        words[0] = cmd(1, 4, 5 + count / 4);
        words[1] = if kind >= world::FIRST {
            world::shader_id(kind)
        } else if kind >= 8 {
            INK_SHADERS[usize::from(kind - 8)]
        } else if kind == 7 {
            BOOT_SHADER
        } else if kind < 2 {
            SHADERS[kind as usize]
        } else {
            if kind < 4 {
                GRAIN_SHADERS[kind as usize - 2]
            } else {
                WINDOW_SHADERS[kind as usize - 4]
            }
        };
        words[2] = u32::from(kind % 2);
        words[3] = if offset == 0 {
            total as u32
        } else {
            (1 << 31) | offset as u32
        };
        // Keep the pinned observation wire unchanged. The desktop's combined
        // lighting and transition shader needs a larger TGSI token budget.
        words[4] = match kind {
            1 if self.mode == ObservationMode::DawnDesktop => 512,
            0 | 1 => 300,
            _ => 4096,
        };
        for (i, word) in words[6..6 + count / 4].iter_mut().enumerate() {
            let mut part = [0; 4];
            for (j, byte) in part.iter_mut().enumerate() {
                *byte = text.get(offset + i * 4 + j).copied().unwrap_or(0);
            }
            *word = u32::from_le_bytes(part);
        }
        let mut used = 6 + count / 4;
        if offset + count == total && self.prelink_pair(kind) {
            // VIRGL_CCMD_LINK_SHADER. Both handles are complete in this
            // context; the provider keeps the previous pair bound.
            words[used..used + 7].copy_from_slice(&[
                cmd(52, 0, 6),
                world::shader_id(kind - 1),
                world::shader_id(kind),
                0,
                0,
                0,
                0,
            ]);
            used += 7;
        }
        self.submit(&words[..used], fence)
    }
    fn bootstrap(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let cfg = self.config;
        if step == 0 {
            let mut c = self.control(0x200, 96, true, fence);
            let name = b"kagiroi-compose";
            c.word(24, name.len() as u32);
            c.bytes[32..32 + name.len()].copy_from_slice(name);
            return Ok(c);
        }
        if step == 1 {
            return Ok(self.resource_op(0x202, cfg.output_resource, fence));
        }
        if (2..=7).contains(&step) {
            let i = ((step - 2) / 3) as usize;
            let id = cfg.source_resources[i];
            let g = cfg.sources[i];
            return Ok(match (step - 2) % 3 {
                0 => self.create_resource(id, g, false, fence),
                1 => {
                    let rows = if i == 1 && self.banded_ui {
                        UHD_UPLOAD_ROWS
                    } else {
                        g.height
                    };
                    self.attach_backing(id, self.backings[i], g.stride * rows, fence)
                }
                _ => self.resource_op(0x202, id, fence),
            });
        }
        if (8..=10).contains(&step) {
            return Ok(match step {
                8 => self.create_resource(
                    cfg.vertex_resource,
                    SurfaceGeometry {
                        width: VERTEX_BYTES as u32,
                        height: 1,
                        stride: 0,
                    },
                    true,
                    fence,
                ),
                9 => self.attach_backing(
                    cfg.vertex_resource,
                    self.backings[2],
                    VERTEX_BYTES as u32,
                    fence,
                ),
                _ => self.resource_op(0x202, cfg.vertex_resource, fence),
            });
        }
        match step {
            11 => self.submit(
                &[cmd(1, 8, 5), SURFACE, cfg.output_resource, BGRA, 0, 0],
                fence,
            ),
            12 => {
                // The desktop supplies premultiplied pixels. Grains supply the
                // original 8-bit color, so OVER rounds only the final RGB sum.
                let over = |src: u32| {
                    1 | (src << 4) | (0x13 << 9) | (1 << 17) | (0x13 << 22) | (0xf << 27)
                };
                let states = [
                    cmd(1, 1, 11),
                    BLEND,
                    0,
                    0,
                    over(1),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    cmd(1, 1, 11),
                    GRAIN_BLEND,
                    0,
                    0,
                    over(3),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ];
                self.submit(
                    &states[..if self.grain_buffer.is_some() { 24 } else { 12 }],
                    fence,
                )
            }
            13 => self.submit(&[cmd(2, 1, 1), BLEND], fence),
            14 => self.submit(
                &[
                    cmd(1, 2, 9),
                    RASTER,
                    (1 << 29) | (1 << 30),
                    1f32.to_bits(),
                    0,
                    0,
                    1f32.to_bits(),
                    0,
                    0,
                    0,
                ],
                fence,
            ),
            15 => self.submit(&[cmd(2, 2, 1), RASTER], fence),
            16 => self.submit(&[cmd(1, 3, 5), DSA, 0, 0, 0, 0], fence),
            17 => self.submit(&[cmd(2, 3, 1), DSA], fence),
            18 => self.submit(&[cmd(1, 5, 9), ELEMENTS, 0, 0, 0, 31, 16, 0, 0, 29], fence),
            19 => self.submit(&[cmd(2, 5, 1), ELEMENTS], fence),
            20 | 21 => {
                let i = (step - 20) as usize;
                self.submit(
                    &[
                        cmd(1, 6, 6),
                        VIEWS[i],
                        cfg.source_resources[i],
                        BGRA | (2 << 24),
                        0,
                        0,
                        0x688,
                    ],
                    fence,
                )
            }
            22 => self.submit(
                &[
                    cmd(1, 7, 9),
                    SAMPLER,
                    2 | (2 << 3)
                        | (2 << 6)
                        | if self.mode == ObservationMode::DawnDesktop {
                            1 << 9 | 1 << 13
                        } else {
                            0
                        },
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
                fence,
            ),
            23 => self.submit(&[cmd(18, 0, 3), 1, 0, SAMPLER], fence),
            24 => self.submit(&[cmd(5, 0, 3), 1, 0, SURFACE], fence),
            25 => self.submit(
                &[
                    cmd(4, 0, 7),
                    0,
                    (cfg.output_width as f32 / 2.).to_bits(),
                    (cfg.output_height as f32 / 2.).to_bits(),
                    0.5f32.to_bits(),
                    (cfg.output_width as f32 / 2.).to_bits(),
                    (cfg.output_height as f32 / 2.).to_bits(),
                    0.5f32.to_bits(),
                ],
                fence,
            ),
            _ => Err(Error::Order),
        }
    }
    fn boot_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let b = self.boot_texture.ok_or(Error::Backing)?;
        match step {
            0 => Ok(self.create_resource(b.id, self.boot_geometry(), false, fence)),
            1 => Ok(self.attach_backing(b.id, b.iova, b.bytes, fence)),
            2 => Ok(self.resource_op(0x202, b.id, fence)),
            3 => self.submit(
                &[
                    cmd(1, 6, 6),
                    BOOT_VIEW,
                    b.id,
                    BGRA | (2 << 24),
                    0,
                    0,
                    0x688,
                    cmd(1, 8, 5),
                    INK_SURFACE,
                    self.config.source_resources[1],
                    BGRA,
                    0,
                    0,
                ],
                fence,
            ),
            _ => Err(Error::Order),
        }
    }
    fn boot_cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let b = self.boot_texture.ok_or(Error::Backing)?;
        match step {
            0 => self.submit(&[cmd(3, 6, 1), BOOT_VIEW], fence),
            1 => self.submit(
                &[
                    cmd(3, 4, 1),
                    BOOT_SHADER,
                    cmd(3, 4, 1),
                    INK_SHADERS[0],
                    cmd(3, 4, 1),
                    INK_SHADERS[1],
                    cmd(3, 8, 1),
                    INK_SURFACE,
                ],
                fence,
            ),
            2 => Ok(self.resource_op(0x203, b.id, fence)),
            3 => Ok(self.resource_op(0x107, b.id, fence)),
            4 => Ok(self.resource_op(0x102, b.id, fence)),
            _ => Err(Error::Order),
        }
    }
    fn append_boot(&self, stream: &mut CommandStream) -> Result<(), Error> {
        let b = self.boot.ok_or(Error::Order)?;
        let (w, h) = raster::logical(self.config.output_width, self.config.output_height);
        let (w, h) = (w as f32, h as f32);

        stream.push(31, &[WINDOW_SHADERS[0], 0])?;
        stream.push(31, &[BOOT_SHADER, 1])?;
        let mut vs = [0; 18];
        vs[2..6].copy_from_slice(&b.shell.map(|v| (v as f32).to_bits()));
        vs[10] = (2. / w).to_bits();
        vs[11] = (2. / h).to_bits();
        stream.push(12, &vs)?;
        let mut fs = [0; 50];
        fs[0] = 1;
        fs[2..].copy_from_slice(&b.uniforms.map(f32::to_bits));
        stream.push(12, &fs)?;
        stream.push(6, &[24, 0, self.config.vertex_resource])?;
        stream.push(10, &[1, 0, BOOT_VIEW, VIEWS[1]])?;
        stream.push(18, &[1, 0, SAMPLER, SAMPLER])?;
        stream.push(8, &[0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0])?;
        for (i, shader) in SHADERS.into_iter().enumerate() {
            stream.push(31, &[shader, i as u32])?;
        }
        Ok(())
    }
    fn window_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let atlas = self.atlas.ok_or(Error::Backing)?;
        let g = self.atlas_geometry().ok_or(Error::Backing)?;
        match step {
            0 => Ok(self.create_resource(atlas.id, g, false, fence)),
            1 => Ok(self.attach_backing(atlas.id, atlas.iova, atlas.bytes, fence)),
            2 => Ok(self.resource_op(0x202, atlas.id, fence)),
            3 => self.submit(
                &[
                    cmd(1, 6, 6),
                    WINDOW_VIEW,
                    atlas.id,
                    BGRA | (2 << 24),
                    0,
                    0,
                    0x688,
                ],
                fence,
            ),
            // The render target shares the output's memory: a window witness
            // reads what lies beneath the windows from here, so that the
            // scanout never holds a frame without them.
            4 => Ok(self.create_resource(
                self.frame_resource()?,
                SurfaceGeometry {
                    width: self.config.output_width,
                    height: self.config.output_height,
                    stride: self.config.output_stride,
                },
                false,
                fence,
            )),
            5 => Ok(self.attach_backing(
                self.frame_resource()?,
                self.config.backing_iova,
                self.config.backing_bytes,
                fence,
            )),
            6 => Ok(self.resource_op(0x202, self.frame_resource()?, fence)),
            7 => self.submit(
                &[
                    cmd(1, 8, 5),
                    FRAME_SURFACE,
                    self.frame_resource()?,
                    BGRA,
                    0,
                    0,
                ],
                fence,
            ),
            _ => Err(Error::Order),
        }
    }
    fn window_cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let atlas = self.atlas.ok_or(Error::Backing)?;
        match step {
            0 => self.submit(&[cmd(3, 6, 1), WINDOW_VIEW], fence),
            1 | 2 => self.submit(&[cmd(3, 4, 1), WINDOW_SHADERS[(step - 1) as usize]], fence),
            3 => Ok(self.resource_op(0x203, atlas.id, fence)),
            4 => Ok(self.resource_op(0x107, atlas.id, fence)),
            5 => Ok(self.resource_op(0x102, atlas.id, fence)),
            6 => self.submit(&[cmd(3, 6, 1), SHARED_VIEW], fence),
            7 => Ok(self.resource_op(0x203, self.shared_resource()?, fence)),
            8 => Ok(self.resource_op(0x102, self.shared_resource()?, fence)),
            9 => self.submit(&[cmd(3, 8, 1), FRAME_SURFACE], fence),
            10 => Ok(self.resource_op(0x203, self.frame_resource()?, fence)),
            11 => Ok(self.resource_op(0x107, self.frame_resource()?, fence)),
            12 => Ok(self.resource_op(0x102, self.frame_resource()?, fence)),
            _ => Err(Error::Order),
        }
    }
    fn shared_resource(&self) -> Result<u32, Error> {
        self.atlas
            .ok_or(Error::Backing)?
            .id
            .checked_add(2)
            .ok_or(Error::Identity)
    }
    fn frame_resource(&self) -> Result<u32, Error> {
        self.atlas
            .ok_or(Error::Backing)?
            .id
            .checked_add(3)
            .ok_or(Error::Identity)
    }
    /// Frames whose sample is read before the frame is complete stay on the
    /// scanout. A window witness is drawn like any other frame: what lies
    /// beneath the windows is read from the target it is drawn on, the
    /// finished frame from the scanout.
    fn frame_target(&self) -> u32 {
        if self.atlas.is_some() && !(self.audit || self.audit_ink) {
            FRAME_SURFACE
        } else {
            SURFACE
        }
    }
    /// Ends the last draw stream of a frame: the whole frame becomes visible at once.
    fn append_present(&self, s: &mut CommandStream) -> Result<(), Error> {
        if self.frame_target() != FRAME_SURFACE {
            return Ok(());
        }
        s.push(
            17,
            &[
                self.config.output_resource,
                0,
                0,
                0,
                0,
                self.frame_resource()?,
                0,
                0,
                0,
                0,
                self.config.output_width,
                self.config.output_height,
                1,
            ],
        )
    }
    pub fn start_shared_upload(&mut self, u: SharedUpload) -> Result<(), Error> {
        if self.phase != Phase::Ready || self.pending.is_some() || self.shared_upload.is_some() {
            return Err(Error::Order);
        }
        let g = self.atlas_geometry().ok_or(Error::Backing)?;
        if !u.dst.fits(g)
            || u.stride.checked_mul(u.dst.height).is_none()
            || u.stride % 4 != 0
            || u.dst.width.checked_mul(4).is_none_or(|w| w > u.stride)
        {
            return Err(Error::Geometry);
        }
        let bytes = u64::from(u.dst.height - 1) * u64::from(u.stride) + u64::from(u.dst.width) * 4;
        let entries = u.segments.get(..u.count).ok_or(Error::Backing)?;
        if entries.is_empty()
            || entries
                .iter()
                .any(|&(addr, n)| n == 0 || addr.checked_add(n.into()).is_none())
            || entries.iter().map(|s| u64::from(s.1)).sum::<u64>() != bytes
        {
            return Err(Error::Backing);
        }
        self.shared_upload = Some(u);
        self.phase = Phase::SharedUpload(if self.shared_created { 3 } else { 0 });
        Ok(())
    }
    fn shared_command(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let id = self.shared_resource()?;
        let u = self.shared_upload.as_ref().ok_or(Error::Order)?;
        match step {
            0 => Ok(self.create_resource(
                id,
                self.atlas_geometry().ok_or(Error::Backing)?,
                false,
                fence,
            )),
            1 => Ok(self.resource_op(0x202, id, fence)),
            2 => self.submit(
                &[cmd(1, 6, 6), SHARED_VIEW, id, BGRA | (2 << 24), 0, 0, 0x688],
                fence,
            ),
            3 => {
                let entries = u.segments.get(..u.count).ok_or(Error::Backing)?;
                let mut c = self.control(0x106, 32 + 16 * entries.len(), false, fence);
                c.word(24, id);
                c.word(28, entries.len() as u32);
                for (i, &(addr, n)) in entries.iter().enumerate() {
                    c.wide(32 + i * 16, addr);
                    c.word(40 + i * 16, n);
                }
                Ok(c)
            }
            4 => {
                let mut c = self.transfer(0x205, id, u.dst.width, u.dst.height, u.stride, fence);
                c.word(24, u.dst.x);
                c.word(28, u.dst.y);
                Ok(c)
            }
            5 => Ok(self.resource_op(0x107, id, fence)),
            _ => Err(Error::Order),
        }
    }
    fn window_transfer(&self, fence: u64) -> Result<Command, Error> {
        let r = self.window_change.ok_or(Error::Order)?;
        let stride = self.atlas_geometry().ok_or(Error::Backing)?.stride;
        let mut c = self.transfer(
            0x205,
            self.atlas.ok_or(Error::Backing)?.id,
            r.width,
            r.height,
            stride,
            fence,
        );
        c.word(24, r.x);
        c.word(28, r.y);
        c.wide(48, r.offset(stride));
        Ok(c)
    }
    fn append_window(&self, index: u8, bind: bool, s: &mut CommandStream) -> Result<(), Error> {
        let q = self.windows().get(index as usize).ok_or(Error::Order)?;
        let pose = q.pose.unwrap_or(WindowPose::REST);
        let (w, h) = raster::logical(self.config.output_width, self.config.output_height);
        let (w, h) = (w as f32, h as f32);

        let mut constants = [0u32; 18];
        for (d, v) in constants[2..]
            .iter_mut()
            .zip(q.rect.map(|v| v as f32).into_iter().chain([
                q.atlas[0] as f32,
                q.atlas[1] as f32,
                pose.strength(),
                q.server_frame as u8 as f32,
                2. / w,
                2. / h,
                1. / self.atlas_geometry().ok_or(Error::Backing)?.width as f32,
                1. / self.atlas_geometry().ok_or(Error::Backing)?.height as f32,
                q.radius as f32,
                if q.server_frame { 9. } else { 0. },
                if q.server_frame { 3. } else { 0. },
                if q.id == TERMINAL_CELLS_ID {
                    -(q.cell_row_origin as f32 + 1.)
                } else if q.server_frame {
                    0.22
                } else {
                    0.
                },
            ]))
        {
            *d = v.to_bits();
        }
        // Adjacent inline quads all use this same vertex stream, sampler
        // and shader pair. Standalone draws always establish their own.
        for (stage, shader) in WINDOW_SHADERS.into_iter().enumerate() {
            if bind {
                s.push(31, &[shader, stage as u32])?;
            }
            constants[0] = stage as u32;
            if stage == 0 {
                // It reads no place in the atlas: what it sizes and moves
                // the quad by takes that room.
                let mut placed = constants;
                placed[6..10].copy_from_slice(&pose.placing());
                s.push(12, &placed)?;
            }
        }
        let region = q.shared.unwrap_or_default();
        let [x, y, width, height] = region.rect;
        let mut extra = [0; 26];
        extra[..18].copy_from_slice(&constants);
        extra[18..26].copy_from_slice(
            &[
                x as f32,
                y as f32,
                (x + width) as f32,
                (y + height) as f32,
                q.shared.map_or(0, |v| v.alpha_mode + 1) as f32,
                q.slice[0] as f32,
                q.slice[1] as f32,
                q.slice[2] as f32,
            ]
            .map(f32::to_bits),
        );
        s.push(12, &extra)?;
        if bind {
            s.push(6, &[24, 0, self.config.vertex_resource])?;
            s.push(18, &[1, 0, SAMPLER, SAMPLER])?;
        }
        s.push(
            10,
            &[
                1,
                0,
                WINDOW_VIEW,
                if q.shared.is_some() {
                    SHARED_VIEW
                } else {
                    WINDOW_VIEW
                },
            ],
        )?;
        s.push(8, &[0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0])?;
        if index + 1 == self.passage_windows() {
            self.finish_desktop_layer(s)?;
        }
        if index + 1 == self.num_windows {
            if self.trail > 0 {
                self.append_trail(s)?;
            }
            Self::bind_desktop(s)?;
            self.append_present(s)?;
        }
        Ok(())
    }
    /// The programs every frame begins with.
    fn bind_desktop(s: &mut CommandStream) -> Result<(), Error> {
        for (stage, shader) in SHADERS.into_iter().enumerate() {
            s.push(31, &[shader, stage as u32])?;
        }
        Ok(())
    }
    /// The last draw of a frame, with the shell's own programs. The place of
    /// the terminal's text is not left out: the trail passes over it.
    fn append_trail(&self, s: &mut CommandStream) -> Result<(), Error> {
        let draw = self.grain_draw.ok_or(Error::Order)?;
        let buffer = self.grain_buffer.ok_or(Error::Backing)?;
        s.push(2 | (5 << 8), &[GRAIN_ELEMENTS])?;
        let mut constants = [0; 18];
        constants[2..].copy_from_slice(&draw.uniforms[..16]);
        constants[10..14].fill(0);
        for (stage, shader) in INK_SHADERS.into_iter().enumerate() {
            s.push(31, &[shader, stage as u32])?;
            constants[0] = stage as u32;
            s.push(12, &constants)?;
        }
        s.push(10, &[1, 0, BOOT_VIEW, 0])?;
        Self::instance_batch(s, buffer.id, 6, draw.count, self.trail)?;
        s.push(2 | (5 << 8), &[ELEMENTS])
    }
    fn window_draw(&self, index: u8, fence: u64) -> Result<Command, Error> {
        let mut stream = CommandStream::new();
        if index == 0 && self.passage_windows() > 0 {
            self.begin_desktop_layer(&mut stream)?;
        }
        for i in index..self.window_batch_end(index) {
            self.append_window(i, i == index, &mut stream)?;
        }
        self.submit(&stream.words[..stream.len], fence)
    }
    // A separate packet can hold the entire atlas list (64 words per
    // additional quad, plus the first binding, trail and one final copy).
    // A transition changes shaders between its desktop and overlay. Keep
    // those commands, and the independent Ink comparison, on their own.
    fn window_batch_end(&self, index: u8) -> u8 {
        if self.passage || self.audit_ink {
            index + 1
        } else {
            self.num_windows
        }
    }
    fn inline_windows(&self) -> u8 {
        if self.audit || self.audit_windows || self.audit_ink || self.passage_windows() > 0 {
            0
        } else if self.passage && self.active_projection().is_some() {
            // The transition overlay and the two corridor layers can leave
            // less than two window draws plus present in the desktop packet.
            self.num_windows.min(1)
        } else if self.active_projection().is_some() {
            self.num_windows.min(2)
        } else if self.ink || self.boot.is_some() {
            // Leave space for the shell, its resolve and the trail.
            self.num_windows.min(8)
        } else {
            self.num_windows
        }
    }
    fn grain_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let b = self.grain_buffer.ok_or(Error::Backing)?;
        Ok(match step {
            0 => self.create_resource(
                b.id,
                SurfaceGeometry {
                    width: b.bytes,
                    height: 1,
                    stride: 0,
                },
                true,
                fence,
            ),
            1 => self.attach_backing(b.id, b.iova, b.bytes, fence),
            2 => self.resource_op(0x202, b.id, fence),
            3 => self.submit(
                &[
                    cmd(1, 5, 21),
                    GRAIN_ELEMENTS,
                    0,
                    0,
                    0,
                    31,
                    0,
                    1,
                    1,
                    31,
                    16,
                    1,
                    1,
                    31,
                    32,
                    1,
                    1,
                    31,
                    48,
                    1,
                    1,
                    31,
                ],
                fence,
            )?,
            _ => return Err(Error::Order),
        })
    }
    fn grain_cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let b = self.grain_buffer.ok_or(Error::Backing)?;
        match step {
            0 => self.submit(
                &[cmd(3, 5, 1), GRAIN_ELEMENTS, cmd(3, 1, 1), GRAIN_BLEND],
                fence,
            ),
            1 | 2 => self.submit(&[cmd(3, 4, 1), GRAIN_SHADERS[(step - 1) as usize]], fence),
            3 => Ok(self.resource_op(0x203, b.id, fence)),
            4 => Ok(self.resource_op(0x107, b.id, fence)),
            5 => Ok(self.resource_op(0x102, b.id, fence)),
            _ => Err(Error::Order),
        }
    }
    fn append_desktop(&self, stream: &mut CommandStream) -> Result<(), Error> {
        for (index, view) in VIEWS.into_iter().enumerate() {
            stream.push(6, &[24, index as u32 * 96, self.config.vertex_resource])?;
            stream.push(10, &[1, 0, view])?;
            stream.push(8, &[0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0])?;
        }
        Ok(())
    }
    fn desktop_draw(&self, fence: u64) -> Result<Command, Error> {
        // Context bindings from the sampled frames are retained. Encode the clear
        // and both ordered draws into the actual DMA request with one fence.
        let mut stream = CommandStream::new();
        if self.active_projection().is_some() {
            // Draw into the private scene target first. Its texture is
            // consumed later in this same ordered command buffer. No
            // intermediate readback or per-pass completion is needed.
            self.append_world(&mut stream)?;
        }
        if self.ink && !self.ink_on_frame() {
            // Detach the sampled UI view before binding it as a render target.
            stream.push(10, &[1, 0, BOOT_VIEW, 0])?;
            self.append_instances(&mut stream, true)?;
        } else if self.atlas.is_some() && self.active_projection().is_none() {
            // The target stays bound between frames; a sampled frame must leave it.
            stream.push(5, &[1, 0, self.frame_target()])?;
        }
        stream.push(7, &[4, 0, 0, 0, 1f32.to_bits(), 0, 0, 0])?;
        if !self.desktop_hidden() {
            self.append_desktop(&mut stream)?;
        }
        if self.ink && self.ink_on_frame() {
            // Composite the city above the lit desktop throughout the flight.
            // The final transition quad sees the same light as a normal UI
            // frame. Windows and the cursor remain in their usual order.
            // A resident resolve establishes its own texture set before
            // drawing. Ordinary lists need the glyph atlas immediately.
            if self.active_projection().is_none() {
                stream.push(10, &[1, 0, BOOT_VIEW, 0])?;
                stream.push(18, &[1, 0, SAMPLER, SAMPLER])?;
            }
            self.append_instances(&mut stream, true)?;
            if self.inline_windows() == 0 {
                stream.push(10, &[1, 0, VIEWS[1], 0])?;
            }
        }
        if self.boot.is_some() {
            self.append_boot(&mut stream)?;
        }
        if !self.ink && !self.audit {
            self.append_instances(&mut stream, false)?;
        }
        for i in 0..self.inline_windows() {
            self.append_window(i, i == 0, &mut stream)?;
        }
        if self.num_windows == 0 {
            if self.trail > 0 {
                self.append_trail(&mut stream)?;
                Self::bind_desktop(&mut stream)?;
            }
            self.append_present(&mut stream)?;
        }
        self.submit(&stream.words[..stream.len], fence)
    }
    fn instance_batch(
        stream: &mut CommandStream,
        id: u32,
        vertices: u32,
        first: u32,
        count: u32,
    ) -> Result<(), Error> {
        if count == 0
            || first
                .checked_add(count)
                .is_none_or(|end| end > GRAIN_MAX as u32)
        {
            return Err(Error::Geometry);
        }
        let offset = GRAIN_QUAD_BYTES as u32 + first * GRAIN_BYTES as u32;
        stream.push(6, &[16, 0, id, GRAIN_BYTES as u32, offset, id])?;
        stream.push(
            8,
            &[0, vertices, 4, 0, count, 0, 0, 0, 0, 0, vertices - 1, 0],
        )
    }
    fn append_instances(&self, stream: &mut CommandStream, ink: bool) -> Result<(), Error> {
        if let Some(draw) = self.grain_draw {
            let b = self.grain_buffer.ok_or(Error::Backing)?;
            if !ink {
                stream.push(2 | (1 << 8), &[GRAIN_BLEND])?;
            }
            stream.push(2 | (5 << 8), &[GRAIN_ELEMENTS])?;
            for (i, id) in (if ink { INK_SHADERS } else { GRAIN_SHADERS })
                .into_iter()
                .enumerate()
            {
                stream.push(31, &[id, i as u32])?;
            }
            let mut constants = [0; 22];
            constants[2..].copy_from_slice(&draw.uniforms);
            if ink && let Some(view) = self.active_projection() {
                // The lens sees only the resident scene's designated resolve.
                constants[15] = if view.layer == 2 { 0.036f32 } else { 0.077f32 }.to_bits();
            }
            if ink && self.passage {
                constants[14] = if self.opaque_desktop { 2f32 } else { 1f32 }.to_bits();
            }
            if ink {
                // Both shell stages address only four constant vectors.
                stream.push(12, &constants[..18])?;
                constants[0] = 1;
                stream.push(12, &constants[..18])?;
                self.append_ink(stream, b.id, draw.count)?;
            } else {
                stream.push(12, &constants)?;
                Self::instance_batch(stream, b.id, 18, 0, draw.count)?;
            }
            // Restore persistent pipeline bindings for the next two UI draws.
            if !ink {
                stream.push(2 | (1 << 8), &[BLEND])?;
            }
            stream.push(2 | (5 << 8), &[ELEMENTS])?;
            Self::bind_desktop(stream)?;
        }
        Ok(())
    }
    fn draw_audit_grains(&self, fence: u64) -> Result<Command, Error> {
        let mut stream = CommandStream::new();
        self.append_instances(&mut stream, false)?;
        self.submit(&stream.words[..stream.len], fence)
    }
    pub fn compared_windows(&mut self, result: bool) -> Result<(), Error> {
        if self.phase != Phase::WindowPixels(result) || self.pending.is_some() {
            return self.fail(Error::Order);
        }
        self.phase = if result {
            Phase::Frame(12)
        } else {
            Phase::WindowDraw(0)
        };
        Ok(())
    }
    pub fn compared(&mut self, result: bool) -> Result<(), Error> {
        if self.phase != Phase::AuditPixels(result) || self.pending.is_some() {
            return self.fail(Error::Order);
        }
        self.phase = if result {
            self.after_desktop()
        } else {
            Phase::AuditDraw
        };
        Ok(())
    }

    /// The whole of `target`, the scanout or the surface frames are drawn on,
    /// comes back into the output's memory.
    fn read_back(&self, target: u32, fence: u64) -> Command {
        let cfg = self.config;
        self.transfer(
            0x206,
            target,
            cfg.output_stride / 4,
            cfg.output_height,
            cfg.output_stride,
            fence,
        )
    }
    fn frame_command(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let cfg = self.config;
        match step {
            0 | 1 => {
                let i = step as usize;
                let g = cfg.sources[i];
                if i == 1
                    && let Some((band, _)) = self.ui_band()
                {
                    let mut c = self.transfer(
                        0x205,
                        cfg.source_resources[i],
                        band.width,
                        band.height,
                        band.width * 4,
                        fence,
                    );
                    c.word(24, band.x);
                    c.word(28, band.y);
                    return Ok(c);
                }
                let region = if i == 1
                    && self.frame.ok_or(Error::Order)?.inputs[1]
                        .identity
                        .bgra_digest
                        .is_none()
                {
                    self.desktop_damage.unwrap_or(TextureRegion::full(g))
                } else {
                    TextureRegion::full(g)
                };
                let mut c = self.transfer(
                    0x205,
                    cfg.source_resources[i],
                    region.width,
                    region.height,
                    g.stride,
                    fence,
                );
                c.word(24, region.x);
                c.word(28, region.y);
                c.wide(48, region.offset(g.stride));
                Ok(c)
            }
            2 => Ok(self.transfer(0x205, cfg.vertex_resource, VERTEX_BYTES as u32, 1, 0, fence)),
            3 => self.submit(
                &[cmd(31, 0, 2), SHADERS[0], 0, cmd(31, 0, 2), SHADERS[1], 1],
                fence,
            ),
            4 => self.submit(&[cmd(7, 0, 8), 4, 0, 0, 0, 1f32.to_bits(), 0, 0, 0], fence),
            5 | 8 => self.submit(
                &[
                    cmd(6, 0, 3),
                    24,
                    if step == 5 { 0 } else { 96 },
                    cfg.vertex_resource,
                ],
                fence,
            ),
            6 | 9 => self.submit(&[cmd(10, 0, 3), 1, 0, VIEWS[usize::from(step == 9)]], fence),
            7 | 10 => self.submit(&[cmd(8, 0, 12), 0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0], fence),
            11 => Ok(self.read_back(cfg.output_resource, fence)),
            12 => {
                let mut c = self.control(0x104, 48, false, fence);
                c.word(32, cfg.output_width);
                c.word(36, cfg.output_height);
                c.word(40, cfg.output_resource);
                Ok(c)
            }
            _ => Err(Error::Order),
        }
    }
    /// After a frame of a new output: show it, then let go of the output the
    /// scanout showed until now. Only the desktop replaces its output, and
    /// only between frames; the frame just flushed is what the scanout shows.
    pub fn begin_handover(&mut self, retiring: u32) -> Result<(), Error> {
        if self.mode != ObservationMode::DawnDesktop
            || self.phase != Phase::Ready
            || self.pending.is_some()
            || self.completed_frames == 0
            || retiring == self.config.output_resource
            || !DESKTOP_OUTPUTS.contains(&retiring)
        {
            return self.fail(Error::Order);
        }
        self.retiring_output = Some(retiring);
        self.phase = Phase::Handover(0);
        Ok(())
    }
    /// Between frames the desktop asks its display which size it wants. The
    /// session owns the control queue, so the question is its own command;
    /// the adapter reads the answer after the terminal validates.
    pub fn begin_display_info(&mut self) -> Result<(), Error> {
        self.between_frames(Phase::DisplayInfo)
    }
    /// Between frames the output comes back into its memory, for a picture
    /// of the screen.
    pub fn begin_picture(&mut self) -> Result<(), Error> {
        self.between_frames(Phase::Picture)
    }
    fn between_frames(&mut self, phase: Phase) -> Result<(), Error> {
        if self.mode != ObservationMode::DawnDesktop
            || self.phase != Phase::Ready
            || self.pending.is_some()
        {
            return self.fail(Error::Order);
        }
        self.phase = phase;
        Ok(())
    }
    fn handover(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let cfg = self.config;
        let retiring = self.retiring_output.ok_or(Error::Order)?;
        match step {
            // SET_SCANOUT: scanout 0 shows the whole new output.
            0 => {
                let mut c = self.control(0x103, 48, false, fence);
                c.word(32, cfg.output_width);
                c.word(36, cfg.output_height);
                c.word(44, cfg.output_resource);
                Ok(c)
            }
            // The frame already drawn reaches the display now.
            1 => self.frame_command(12, fence),
            2 => Ok(self.resource_op(0x107, retiring, fence)),
            3 => Ok(self.resource_op(0x102, retiring, fence)),
            _ => Err(Error::Order),
        }
    }
    fn cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let cfg = self.config;
        if step < 10 {
            let (kind, handle) = OBJECTS[step as usize];
            return self.submit(&[cmd(3, kind, 1), handle], fence);
        }
        let resources = [
            cfg.vertex_resource,
            cfg.source_resources[1],
            cfg.source_resources[0],
            cfg.output_resource,
        ];
        match step {
            10..=13 => Ok(self.resource_op(0x203, resources[(step - 10) as usize], fence)),
            14..=16 => Ok(self.resource_op(0x107, resources[(step - 14) as usize], fence)),
            17..=19 => Ok(self.resource_op(0x102, resources[(step - 17) as usize], fence)),
            20 => Ok(self.control(0x201, 24, true, fence)),
            _ => Err(Error::Order),
        }
    }
    pub fn begin(&mut self, fence: u64) -> Result<Command, Error> {
        if self.pending.is_some() {
            return self.fail(Error::Order);
        }
        if fence == 0 || fence == u64::MAX || fence <= self.last_fence {
            return self.fail(Error::Fence);
        }
        let command = match self.phase {
            Phase::WorldInit(n) => self.world_init(n, fence),
            Phase::WorldTransfer(id) => self.world_transfer(id, false, fence),
            Phase::WorldCopy(id) => self.world_transfer(id, true, fence),
            Phase::WorldCleanup(n) => self.world_cleanup(n, fence),
            Phase::SceneInit(step) => self.scene_init(step, fence),
            Phase::SceneCleanup(step) => self.scene_cleanup(step, fence),
            Phase::BootInit(n) => self.boot_init(n, fence),
            Phase::BootCleanup(n) => self.boot_cleanup(n, fence),
            Phase::BootTransfer => {
                let r = self.boot_upload.ok_or(Error::Order)?;
                Ok(self.transfer(
                    0x205,
                    self.boot_texture.ok_or(Error::Backing)?.id,
                    r.width,
                    r.height,
                    self.config.output_stride,
                    fence,
                ))
            }
            Phase::WindowInit(step) => self.window_init(step, fence),
            Phase::WindowTransfer => self.window_transfer(fence),
            Phase::SharedUpload(step) => self.shared_command(step, fence),
            Phase::WindowDraw(i) => self.window_draw(i, fence),
            Phase::WindowCleanup(step) => self.window_cleanup(step, fence),
            Phase::GrainInit(step) => self.grain_init(step, fence),
            Phase::GrainCleanup(step) => self.grain_cleanup(step, fence),
            Phase::GrainTransfer => {
                let id = self.grain_buffer.ok_or(Error::Backing)?.id;
                let (from, bytes) = self.grain_span().ok_or(Error::Order)?;
                let mut c = self.transfer(0x205, id, bytes, 1, 0, fence);
                c.word(24, from);
                c.wide(48, from.into());
                Ok(c)
            }
            Phase::Bootstrap(step) => self.bootstrap(step, fence),
            Phase::Shader { kind, offset } => self.shader(kind, offset, fence),
            Phase::Frame(step) => self.frame_command(step, fence),
            Phase::DesktopDraw => self.desktop_draw(fence),
            Phase::AuditDraw => self.draw_audit_grains(fence),
            Phase::WindowRead(false) if self.frame_target() == FRAME_SURFACE => self
                .frame_resource()
                .map(|target| self.read_back(target, fence)),
            Phase::AuditRead(_) | Phase::WindowRead(_) | Phase::InkRead | Phase::Picture => {
                self.frame_command(11, fence)
            }
            Phase::Handover(step) => self.handover(step, fence),
            Phase::DisplayInfo => {
                let mut c = self.control(0x100, 24, false, fence);
                c.response_bytes = DISPLAY_INFO_BYTES;
                c.response_type = OK_DISPLAY_INFO;
                Ok(c)
            }
            Phase::Cleanup(step) => self.cleanup(step, fence),
            _ => return self.fail(Error::Order),
        };
        let command = match command {
            Ok(command) => command,
            Err(e) => return self.fail(e),
        };
        self.last_fence = fence;
        self.pending = Some(command);
        Ok(command)
    }
    /// Exact initialized bytes must still match before the owner's avail write.
    pub fn validate_pending(&mut self, generation: u64, bytes: &[u8]) -> Result<(), Error> {
        if self.phase == Phase::Unknown {
            return Err(Error::Order);
        }
        if generation != self.config.lifecycle_generation {
            return self.fail(Error::Generation);
        }
        if self.pending.is_none_or(|c| c.bytes() != bytes) {
            return self.fail(Error::Request);
        }
        Ok(())
    }
    /// Called only after the owner has validated actual notify/head/used binding.
    pub fn complete(
        &mut self,
        generation: u64,
        used_idx: u16,
        response: &[u8],
    ) -> Result<Terminal, Error> {
        if self.phase == Phase::Unknown {
            return Err(Error::Order);
        }
        let Some(c) = self.pending else {
            return self.fail(Error::Order);
        };
        if generation != self.config.lifecycle_generation {
            return self.fail(Error::Generation);
        }
        if response.len() != 24 {
            return self.fail(Error::Response);
        }
        let word = |off| u32::from_le_bytes(response[off..off + 4].try_into().unwrap());
        if word(4) != 1
            || u64::from_le_bytes(response[8..16].try_into().unwrap()) != c.fence_id
            || word(16) != c.context_id
            || word(20) != 0
            || self
                .last_used
                .is_some_and(|previous| used_idx != previous.wrapping_add(1))
        {
            return self.fail(Error::Response);
        }
        if (0x1200..=0x1205).contains(&word(0)) {
            return self.fail(Error::Device(word(0)));
        }
        if word(0) != c.response_type {
            return self.fail(Error::Response);
        }
        let terminal = Terminal {
            fence_id: c.fence_id,
            used_idx,
        };
        if raster::SPLIT || cfg!(test) {
            let projected = c.phase == Phase::DesktopDraw
                && !self.passage
                && self.active_projection().is_some();
            self.observe_terminal(&c, projected);
        }
        match self.phase {
            Phase::WorldInit(1) if self.world.buffers_ready => self.phase = Phase::WorldInit(6),
            Phase::WorldInit(5) => {
                self.world.buffers_ready = true;
                self.phase = if self.world.projection.is_none() {
                    Phase::Staging(StagingKind::World(0))
                } else {
                    Phase::WorldInit(6)
                };
            }
            Phase::WorldInit(world::FINISH_INIT) => self.phase = self.initialized_world()?,
            Phase::WorldInit(n) => self.phase = Phase::WorldInit(n + 1),
            Phase::WorldTransfer(id) => self.phase = Phase::WorldCopy(id),
            Phase::WorldCopy(id) => self.phase = self.world_copied(id)?,
            Phase::WorldCleanup(0) if !self.world.resident => {
                self.phase = if self.world.buffers_ready {
                    Phase::WorldCleanup(3)
                } else {
                    self.cleanup_after_world()
                };
            }
            Phase::WorldCleanup(6) if !self.world.resident => {
                self.world.buffers_ready = false;
                self.phase = self.cleanup_after_world();
            }
            Phase::WorldCleanup(world::FINISH_CLEANUP) => {
                self.world.resident = false;
                self.world.buffers_ready = false;
                self.phase = Phase::SceneCleanup(0);
            }
            Phase::WorldCleanup(n) => self.phase = Phase::WorldCleanup(n + 1),
            Phase::SceneInit(2) => {
                self.scene.resident = true;
                self.phase = self.prepare_world();
            }
            Phase::SceneInit(n) => self.phase = Phase::SceneInit(n + 1),
            Phase::SceneCleanup(2) => {
                self.scene.resident = false;
                self.phase = Phase::BootCleanup(0);
            }
            Phase::SceneCleanup(n) => self.phase = Phase::SceneCleanup(n + 1),
            Phase::Bootstrap(10) => self.phase = Phase::Shader { kind: 0, offset: 0 },
            Phase::Bootstrap(25) => {
                self.phase = if self.grain_buffer.is_some() {
                    Phase::GrainInit(0)
                } else if self.atlas.is_some() {
                    Phase::WindowInit(0)
                } else {
                    Phase::Ready
                }
            }
            Phase::BootInit(3) => self.phase = Phase::Shader { kind: 7, offset: 0 },
            Phase::BootInit(n) => self.phase = Phase::BootInit(n + 1),
            Phase::BootCleanup(4) => self.phase = Phase::WindowCleanup(0),
            Phase::BootCleanup(n) => self.phase = Phase::BootCleanup(n + 1),
            Phase::BootTransfer => {
                self.boot_upload = None;
                self.phase = if self.window_change.is_some() {
                    Phase::WindowTransfer
                } else {
                    self.first_upload()
                };
            }
            Phase::WindowInit(7) => self.phase = Phase::Shader { kind: 4, offset: 0 },
            Phase::WindowInit(step) => self.phase = Phase::WindowInit(step + 1),
            Phase::SharedUpload(5) => {
                self.shared_created = true;
                self.shared_upload = None;
                self.phase = Phase::Ready;
            }
            Phase::SharedUpload(step) => self.phase = Phase::SharedUpload(step + 1),
            Phase::WindowCleanup(5) if !self.shared_created => self.phase = Phase::WindowCleanup(9),
            Phase::WindowCleanup(12) => {
                self.phase = if self.grain_buffer.is_some() {
                    Phase::GrainCleanup(0)
                } else {
                    Phase::Cleanup(0)
                }
            }
            Phase::WindowCleanup(step) => self.phase = Phase::WindowCleanup(step + 1),
            Phase::WindowTransfer => {
                self.window_change = None;
                self.phase = self.first_upload();
            }
            Phase::WindowRead(result) => {
                if result {
                    self.frame.as_mut().ok_or(Error::Order)?.readback = Some(terminal);
                }
                self.phase = Phase::WindowPixels(result);
            }
            Phase::WindowDraw(index) => {
                let end = self.window_batch_end(index);
                self.phase = if end < self.num_windows {
                    Phase::WindowDraw(end)
                } else if self.audit_windows {
                    Phase::WindowRead(true)
                } else {
                    Phase::Frame(12)
                }
            }
            Phase::GrainInit(3) => self.phase = Phase::Shader { kind: 2, offset: 0 },
            Phase::GrainInit(step) => self.phase = Phase::GrainInit(step + 1),
            Phase::GrainTransfer => self.phase = self.first_texture(),
            Phase::GrainCleanup(5) => self.phase = Phase::Cleanup(0),
            Phase::GrainCleanup(step) => self.phase = Phase::GrainCleanup(step + 1),
            Phase::Bootstrap(step) => self.phase = Phase::Bootstrap(step + 1),
            Phase::Shader { kind, offset } => {
                let total = (self.shader_text(kind)?.len() + 3) & !3;
                let chunk = Self::shader_chunk(kind);
                let next = offset + (total - offset).min(chunk);
                self.phase = if next < total {
                    Phase::Shader { kind, offset: next }
                } else if self.prelink_pair(kind) {
                    self.world.stats.linked_pairs += 1;
                    self.first_transfer()
                } else if kind == world::LAST {
                    Phase::Staging(StagingKind::World(0))
                } else if kind >= world::FIRST || kind % 2 == 0 {
                    Phase::Shader {
                        kind: kind + 1,
                        offset: 0,
                    }
                } else if kind == 3 && self.atlas.is_some() {
                    Phase::WindowInit(0)
                } else if kind == 5 && self.boot_texture.is_some() {
                    Phase::BootInit(0)
                } else if kind == 7 {
                    Phase::Shader { kind: 8, offset: 0 }
                } else if kind == 3 || kind == 5 || kind == 9 {
                    Phase::Ready
                } else {
                    Phase::Bootstrap(11)
                };
            }
            Phase::DesktopDraw => {
                self.frame.as_mut().ok_or(Error::Order)?.desktop_draw = Some(terminal);
                self.phase = if self.audit {
                    Phase::AuditRead(false)
                } else {
                    self.after_desktop()
                };
            }
            Phase::AuditDraw => {
                self.frame.as_mut().ok_or(Error::Order)?.desktop_draw = Some(terminal);
                self.phase = Phase::AuditRead(true);
            }
            Phase::InkRead => {
                self.frame.as_mut().ok_or(Error::Order)?.readback = Some(terminal);
                self.phase = Phase::InkPixels;
            }
            Phase::AuditRead(result) => {
                if result {
                    self.frame.as_mut().ok_or(Error::Order)?.readback = Some(terminal);
                }
                self.phase = Phase::AuditPixels(result);
            }
            Phase::Frame(1) if self.ui_band().is_some_and(|(_, last)| !last) => {
                self.ui_rows_sent += self.ui_band().ok_or(Error::Order)?.0.height;
                self.phase = Phase::Staging(StagingKind::Source(1));
            }
            Phase::Frame(step) => {
                if step == 1 {
                    self.ui_rows_sent = 0;
                }
                let frame = self.frame.as_mut().unwrap();
                match step {
                    0..=2 => frame.uploads[step as usize] = Some(terminal),
                    7 => frame.draws[0] = Some(terminal),
                    10 => frame.draws[1] = Some(terminal),
                    11 => frame.readback = Some(terminal),
                    12 => frame.flush = Some(terminal),
                    _ => {}
                }
                let steady =
                    self.mode == ObservationMode::DawnDesktop && frame.ordinal > MAX_FRAMES;
                let vertices = if steady
                    && self.last_opaque_desktop == Some(self.opaque_desktop)
                    && self.prior_inputs.is_some_and(|prior| {
                        prior
                            .iter()
                            .zip(frame.inputs.iter())
                            .all(|(a, b)| a.x == b.x && a.y == b.y)
                    }) {
                    Phase::DesktopDraw
                } else {
                    Phase::Staging(StagingKind::Vertices)
                };
                self.phase = match step {
                    0 if self.mode == ObservationMode::DawnDesktop
                        && frame.ordinal > 3
                        && self
                            .prior_inputs
                            .is_some_and(|prior| prior[1] == frame.inputs[1]) =>
                    {
                        vertices
                    }
                    0 => Phase::Staging(StagingKind::Source(1)),
                    1 => vertices,
                    2 if steady => Phase::DesktopDraw,
                    10 if self.mode == ObservationMode::DawnDesktop && frame.ordinal > 3 => {
                        Phase::Frame(12)
                    }
                    12 if self.mode == ObservationMode::DawnDesktop => {
                        self.last_opaque_desktop = Some(self.opaque_desktop);
                        self.desktop_damage = None;
                        self.completed_frames = frame.ordinal;
                        self.prior_inputs = Some(frame.inputs);
                        Phase::Ready
                    }
                    11 => Phase::Pixels,
                    12 => Phase::Held,
                    _ => Phase::Frame(step + 1),
                };
            }
            Phase::Handover(3) => {
                self.retiring_output = None;
                self.phase = Phase::Ready;
            }
            Phase::Handover(step) => self.phase = Phase::Handover(step + 1),
            Phase::DisplayInfo | Phase::Picture => self.phase = Phase::Ready,
            Phase::Cleanup(20) => self.phase = Phase::Closed,
            Phase::Cleanup(step) => self.phase = Phase::Cleanup(step + 1),
            _ => return self.fail(Error::Order),
        }
        self.pending = None;
        self.last_used = Some(used_idx);
        Ok(terminal)
    }
    /// The adapter supplies hashes of the actual verified readback, never a CPU
    /// expected image. This receipt retains facts; it is not pixel verification.
    pub fn retain_readback(
        &mut self,
        generation: u64,
        ordinal: u32,
        pixels: PixelDigests,
    ) -> Result<(), Error> {
        if self.phase != Phase::Pixels || self.pending.is_some() {
            return self.fail(Error::Order);
        }
        if generation != self.config.lifecycle_generation {
            return self.fail(Error::Generation);
        }
        let frame = self.frame.as_mut().unwrap();
        if ordinal != frame.ordinal
            || pixels.rgb == [0; 32]
            || pixels.bgra == [0; 32]
            || frame.uploads.iter().any(Option::is_none)
            || frame.draws.iter().any(Option::is_none)
            || frame.readback.is_none()
        {
            return self.fail(Error::Digest);
        }
        frame.pixels = Some(pixels);
        self.phase = Phase::Frame(12);
        Ok(())
    }
    pub fn ack_frame(
        &mut self,
        generation: u64,
        ordinal: u32,
        rgb_digest: [u8; 32],
    ) -> Result<(), Error> {
        if self.phase != Phase::Held || self.pending.is_some() {
            return self.fail(Error::Order);
        }
        if generation != self.config.lifecycle_generation {
            return self.fail(Error::Generation);
        }
        let frame = self.frame.unwrap();
        if ordinal != frame.ordinal || frame.pixels.is_none_or(|p| p.rgb != rgb_digest) {
            return self.fail(Error::Digest);
        }
        self.completed_frames = ordinal;
        self.prior_inputs = Some(frame.inputs);
        self.phase = Phase::Ready;
        Ok(())
    }
    /// Only all-known terminals and a released hold admit cleanup. Output1's
    /// backing/resource remain owned by the existing normal GPU close owner.
    pub fn begin_cleanup(&mut self) -> Result<(), Error> {
        if self.phase != Phase::Ready || self.pending.is_some() {
            return self.fail(Error::Order);
        }
        self.phase = if self.world.resident || self.world.stats.linked_pairs != 0 {
            Phase::WorldCleanup(0)
        } else {
            self.cleanup_after_world()
        };
        Ok(())
    }
    fn cleanup_after_world(&self) -> Phase {
        if self.scene.resident {
            Phase::SceneCleanup(0)
        } else if self.boot_texture.is_some() {
            Phase::BootCleanup(0)
        } else if self.atlas.is_some() {
            Phase::WindowCleanup(0)
        } else if self.grain_buffer.is_some() {
            Phase::GrainCleanup(0)
        } else {
            Phase::Cleanup(0)
        }
    }
}
const fn cmd(op: u32, object: u32, payload: usize) -> u32 {
    op | (object << 8) | ((payload as u32) << 16)
}

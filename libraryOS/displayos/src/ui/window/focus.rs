use crate::drivers::framebuffer as fb;
use crate::ui::dawn::{DAWN_DIRTY_MAX_RECTS, DawnDirtyRectV1, DawnDirtySetV1};
use crate::ui::shell::spatial::transition::Passage;
use crate::ui::shell::{self, SHELL_REGION_COUNT, ShellLayoutV1, ShellRect, ShellSnapshotV1};
use crate::ui::shell_feed::{AnimationKind, AnimationTiming};
use crate::ui::theme::{TITLE_BAR_H, tint};
use heapless::Vec;

use super::geometry::outside_of_corner_rect;
use super::manager::{
    Rect, Window, button_rects_for_rect, client_bg_color, ext_covers_client, is_bare_client,
    reserved_start_y, surf_slice, surf_slice_mut,
};

pub struct WinList<const N: usize> {
    pub list: Vec<Window, N>,
}

impl<const N: usize> WinList<N> {
    pub const fn new() -> Self {
        Self { list: Vec::new() }
    }
    pub fn push(&mut self, w: Window) -> bool {
        self.list.push(w).is_ok()
    }
}

// ------------------ Surface helpers ------------------

#[inline]
fn pack_rgb(rgb: [u8; 3]) -> u32 {
    (0xFFu32 << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

#[inline]
fn mix_rgb(a: [u8; 3], b: [u8; 3], t: u8) -> [u8; 3] {
    let t = t as u16;
    let inv = 255u16 - t;
    [
        (((a[0] as u16) * inv + (b[0] as u16) * t) / 255) as u8,
        (((a[1] as u16) * inv + (b[1] as u16) * t) / 255) as u8,
        (((a[2] as u16) * inv + (b[2] as u16) * t) / 255) as u8,
    ]
}

fn fill(buf: &mut [u32], w: usize, h: usize, color: u32) {
    if w == 0 || h == 0 {
        return;
    }
    for px in buf.iter_mut() {
        *px = color;
    }
}

#[derive(Clone, Copy)]
struct FillRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn fill_rect(buf: &mut [u32], w: usize, h: usize, rect: FillRect, color: u32) {
    if w == 0 || h == 0 || rect.w <= 0 || rect.h <= 0 {
        return;
    }
    let x0 = rect.x.max(0) as usize;
    let y0 = rect.y.max(0) as usize;
    let x1 = (rect.x + rect.w).min(w as i32).max(0) as usize;
    let y1 = (rect.y + rect.h).min(h as i32).max(0) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for yy in y0..y1 {
        let row = yy * w;
        for xx in x0..x1 {
            buf[row + xx] = color;
        }
    }
}

fn draw_hline(buf: &mut [u32], w: usize, h: usize, y: usize, x0: usize, x1: usize, color: u32) {
    if w == 0 || h == 0 || y >= h {
        return;
    }
    let x1 = x1.min(w);
    if x0 >= x1 {
        return;
    }
    let row = y * w;
    for xx in x0..x1 {
        buf[row + xx] = color;
    }
}

fn draw_vline(buf: &mut [u32], w: usize, h: usize, x: usize, y0: usize, y1: usize, color: u32) {
    if w == 0 || h == 0 || x >= w {
        return;
    }
    let y1 = y1.min(h);
    if y0 >= y1 {
        return;
    }
    for yy in y0..y1 {
        buf[yy * w + x] = color;
    }
}

fn draw_grid(buf: &mut [u32], w: usize, h: usize, step_x: usize, step_y: usize, color: u32) {
    if step_x == 0 || step_y == 0 {
        return;
    }
    for y in (0..h).step_by(step_y) {
        draw_hline(buf, w, h, y, 0, w, color);
    }
    for x in (0..w).step_by(step_x) {
        draw_vline(buf, w, h, x, 0, h, color);
    }
}

fn seed_terminal(buf: &mut [u32], w: usize, h: usize) {
    let base = [0x06, 0x09, 0x0C];
    fill(buf, w, h, pack_rgb(base));
    let grid = pack_rgb(tint(base, 6));
    draw_grid(buf, w, h, 32, 16, grid);
    let text = pack_rgb([0x86, 0xE2, 0xA0]);
    let mut y = 10usize;
    let mut line = 0usize;
    while y + 2 < h && line < 28 {
        let pad = (line % 4) * 6;
        let trim = (line % 3) * 18;
        let mut len = w.saturating_sub(20 + pad + trim);
        if len < 48 {
            len = w.saturating_sub(16);
        }
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: (10 + pad) as i32,
                y: y as i32,
                w: len as i32,
                h: 2,
            },
            text,
        );
        y = y.saturating_add(12);
        line += 1;
    }
    if h > 18 {
        let prompt = pack_rgb(crate::ui::theme::live_colors().accent);
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: 10,
                y: (h as i32) - 14,
                w: 10,
                h: 3,
            },
            prompt,
        );
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: 24,
                y: (h as i32) - 14,
                w: (w as i32) - 34,
                h: 2,
            },
            text,
        );
    }
}

fn seed_pulse(buf: &mut [u32], w: usize, h: usize) {
    let base = tint(crate::ui::theme::live_colors().card, 6);
    let top = tint(base, 16);
    let bot = tint(base, -6);
    if h > 1 {
        for y in 0..h {
            let t = ((y * 255) / (h - 1).max(1)) as u8;
            let col = pack_rgb(mix_rgb(top, bot, t));
            let row = y * w;
            for x in 0..w {
                buf[row + x] = col;
            }
        }
    } else {
        fill(buf, w, h, pack_rgb(base));
    }
    let grid = pack_rgb(tint(base, 10));
    draw_grid(buf, w, h, 48, 24, grid);
    let wave = pack_rgb(crate::ui::theme::live_colors().accent);
    let mid = (h as i32) / 2;
    let amp = (h as i32).saturating_sub(20) / 3;
    let period = 64usize;
    if amp > 0 && period > 1 {
        let half = (period / 2).max(1) as i32;
        for x in 0..w {
            let phase = (x % period) as i32;
            let tri = if phase < half {
                phase
            } else {
                (period as i32) - phase
            };
            let y = mid - amp + (tri * (amp * 2) / half);
            if y >= 1 && y < (h as i32) - 1 {
                let y0 = y as usize;
                buf[y0 * w + x] = wave;
                buf[(y0 + 1).min(h - 1) * w + x] = wave;
            }
        }
    }
}

fn seed_trace(buf: &mut [u32], w: usize, h: usize, seed_base: u32) {
    let base = tint(crate::ui::theme::live_colors().card, 2);
    fill(buf, w, h, pack_rgb(base));
    let grid = pack_rgb(tint(base, 10));
    draw_grid(buf, w, h, 48, 24, grid);
    let bar = pack_rgb(tint(crate::ui::theme::live_colors().accent, -12));
    let mut seed = seed_base.wrapping_mul(1103515245).wrapping_add(12345);
    let bar_w = 6usize;
    let gap = 4usize;
    let mut x = 10usize;
    while x + bar_w < w.saturating_sub(10) {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        let val = ((seed >> 16) & 0xFF) as usize;
        let mut bh = (val * h.saturating_sub(24)) / 255;
        if bh < 8 {
            bh = 8;
        }
        let y0 = h.saturating_sub(bh + 8);
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: x as i32,
                y: y0 as i32,
                w: bar_w as i32,
                h: bh as i32,
            },
            bar,
        );
        x += bar_w + gap;
    }
}

fn seed_inspector(buf: &mut [u32], w: usize, h: usize) {
    let base = tint(crate::ui::theme::live_colors().card, 4);
    fill(buf, w, h, pack_rgb(base));
    let grid = pack_rgb(tint(base, 10));
    draw_grid(buf, w, h, 40, 20, grid);
    let card = pack_rgb(tint(base, 12));
    let line = pack_rgb(tint(base, 20));
    let pad = 12i32;
    let mut y = pad;
    let card_h = (h as i32 - pad * 4) / 3;
    for _ in 0..3 {
        let ch = card_h.max(18);
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: pad,
                y,
                w: (w as i32) - pad * 2,
                h: ch,
            },
            card,
        );
        fill_rect(
            buf,
            w,
            h,
            FillRect {
                x: pad,
                y,
                w: (w as i32) - pad * 2,
                h: 1,
            },
            line,
        );
        y += ch + pad;
    }
    let chip = pack_rgb(crate::ui::theme::live_colors().accent);
    let chip_w = (w as i32 / 4).max(28);
    fill_rect(
        buf,
        w,
        h,
        FillRect {
            x: pad + 6,
            y: pad + 6,
            w: chip_w,
            h: 6,
        },
        chip,
    );
}

fn seed_notes(buf: &mut [u32], w: usize, h: usize) {
    let base = tint(crate::ui::theme::live_colors().card, 8);
    fill(buf, w, h, pack_rgb(base));
    let line = pack_rgb(tint(base, 16));
    let mut y = 12usize;
    while y < h {
        draw_hline(buf, w, h, y, 10, w.saturating_sub(10), line);
        y = y.saturating_add(14);
    }
    let margin = pack_rgb(tint(base, 24));
    draw_vline(buf, w, h, 18, 8, h.saturating_sub(8), margin);
}

fn seed_surface_with_phase(win: &mut Window, phase: u16) {
    // 新規サーフェスをウィンドウ背景色で初期化する
    if win.surf_w <= 0 || win.surf_h <= 0 {
        return;
    }
    if let Some(buf) = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h) {
        let w = win.surf_w as usize;
        let h = win.surf_h as usize;
        match win.id {
            1 => seed_terminal(buf, w, h),
            2 => seed_pulse(buf, w, h),
            3 => seed_trace(buf, w, h, win.id as u32),
            4 => seed_inspector(buf, w, h),
            5 => seed_notes(buf, w, h),
            // Only a fresh surface gets the terminal's empty background; the
            // terminal owns those pixels afterwards.
            6 => {
                let _ = render_dawn_surface(buf, w, h, phase, true);
            }
            _ => {
                let px = pack_rgb(plain_client_color());
                fill(buf, w, h, px);
            }
        }
    }
}

// ------------------ Dawn shell ------------------

/// Where Dawn is between power on and the desktop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellBoot {
    /// No surface has been drawn yet.
    Pending,
    /// The boot scene owns the surface; the terminal is held.
    Scene {
        started_ms: u64,
    },
    /// The table is becoming the desktop (`ShellSurfaceState::assembly`).
    Assemble {
        started_ms: u64,
    },
    Done,
}

/// Desktop base built while the first boot table is visible.
struct BootBase {
    generation: u64,
    started_ms: u64,
    layout: ShellLayoutV1,
    pixels: alloc::vec::Vec<u32>,
}

struct BootPreparation {
    start_ms: u64,
    table_handoff_ms: u64,
    not_before_ms: u64,
    submitted: bool,
}
struct ShellAssembly {
    preparation: Option<BootPreparation>,
    table: Option<alloc::sync::Arc<alloc::vec::Vec<u32>>>,
    warming: bool,
    particles: ShellGpuParticles,
    timing: AnimationTiming,
    frame: shell::ShellBootFrameV1,
    desktop: alloc::vec::Vec<u32>,
    dots: alloc::vec::Vec<shell::ShellDotV1>,
    /// How long the table was shown before, and the frames drawn since.
    scene_ms: u64,
    frames: u16,
}

impl Drop for ShellAssembly {
    fn drop(&mut self) {
        if let Some(table) = self.table.as_ref() {
            crate::drivers::virtio_gpu::clear_boot_image(table);
        }
    }
}

/// The boot shown again on request (`shell boot`): the table runs on a
/// clock of its own, set so that it starts shortly before the first step.
#[derive(Clone, Copy)]
struct ShellReplay {
    /// The moment that stands for power on.
    clock0_ms: u64,
    /// The first frame paints the whole surface, over the desktop.
    full_pending: bool,
}

/// How a boot scene ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellBootOutcome {
    /// None has ended yet.
    None,
    /// The table became the desktop, for the whole time of that motion.
    Assembled,
    /// The table was becoming the desktop when an input ended it.
    Cut,
    /// The desktop was shown at once because of an input during the table.
    AtOnceInput,
    /// The desktop was shown at once: motion is off.
    AtOnceMotionOff,
    /// The desktop was shown at once: no layout or no memory for the motion.
    AtOnceUnbuilt,
}

/// How a boot scene ran: measured, not planned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellBootReport {
    pub outcome: ShellBootOutcome,
    /// How long the table was shown.
    pub scene_ms: u64,
    /// Frames drawn while the table became the desktop, and over how long.
    pub frames: u16,
    pub ms: u64,
    /// The kind of input that ended it, when one did (`UiInputKind::name`);
    /// "hidden" when Dawn was not shown.
    pub input: &'static str,
}

impl ShellBootReport {
    const NONE: Self = Self {
        outcome: ShellBootOutcome::None,
        scene_ms: 0,
        frames: 0,
        ms: 0,
        input: "",
    };
}

/// The reports of the boot itself and of the last time it was shown again.
static SHELL_BOOT_REPORTS: crate::util::sync::Mutex<[ShellBootReport; 2]> =
    crate::util::sync::Mutex::new([ShellBootReport::NONE; 2]);

/// `[the boot, the last time it was shown again]`.
pub fn shell_boot_reports() -> [ShellBootReport; 2] {
    *SHELL_BOOT_REPORTS.lock()
}

fn note_boot(replay: bool, report: ShellBootReport) {
    SHELL_BOOT_REPORTS.lock()[usize::from(replay)] = report;
}

#[derive(Default)]
struct ShellGpuParticles {
    scene: Option<alloc::sync::Arc<shell::GrainScene>>,
    attempted: bool,
    preparing: bool,
    started_ms: u64,
}
impl ShellGpuParticles {
    fn publish(
        &mut self,
        time: f32,
        rect: [i32; 4],
        create: impl FnOnce() -> Option<alloc::sync::Arc<shell::GrainScene>>,
    ) -> bool {
        use crate::drivers::virtio_gpu;
        if !virtio_gpu::dawn_grains_available() {
            return false;
        }
        if !self.attempted {
            if self.started_ms == 0 {
                self.started_ms = crate::orchestrator::monotonic_ms();
            }
            let clock = crate::ui::runtime::rdtsc();
            self.scene = create();
            virtio_gpu::scene_work_since(clock);
            self.attempted = true;
        }
        self.scene.as_ref().is_some_and(|s| {
            virtio_gpu::publish_dawn_grains(virtio_gpu::DawnGrainFrame {
                data: s.data.clone(),
                preparing: self.preparing,
                started_ms: self.started_ms,
                reference: shell::paint_grain_reference,
                time,
                motion: s.motion as u8,
                palette: s.palette,
                shell: rect,
            })
        })
    }
}
impl Drop for ShellGpuParticles {
    fn drop(&mut self) {
        if let Some(scene) = self.scene.as_ref() {
            crate::drivers::virtio_gpu::clear_dawn_grains(&scene.data);
        }
    }
}

/// A window on its way in or out, drawn on the shell's own surface.
struct ShellFxRun {
    timing: AnimationTiming,
    fx: shell::ShellFxV1,
    /// What a frame can touch, and what the surface showed there before.
    cover: ShellRect,
    under: alloc::vec::Vec<u32>,
    /// Frames drawn so far, for the measured pace.
    frames: u16,
}

/// How the arrivals and leavings of windows went, counted since boot:
/// begun, run for their whole time, and ended early (a key, a redraw of the
/// whole surface, a hidden shell).
static SHELL_FX_COUNTS: [core::sync::atomic::AtomicU32; 3] = [
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
];

/// `[begun, ran whole, ended early]` for the arrivals and leavings of
/// windows since boot.
pub fn shell_fx_counts() -> [u32; 3] {
    core::array::from_fn(|at| SHELL_FX_COUNTS[at].load(core::sync::atomic::Ordering::Relaxed))
}

fn count_fx(which: usize) {
    SHELL_FX_COUNTS[which].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// The window the running entrance stands for; zero when there is none. It
/// is not drawn until its last row has become surface.
static SHELL_FX_VEIL: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

/// True for a window the shell's entrance is drawing for now.
pub fn shell_fx_veils(id: u16) -> bool {
    id != 0 && SHELL_FX_VEIL.load(core::sync::atomic::Ordering::Relaxed) == id
}

/// After the last boot step the scene stays for this long, so the final tick
/// can be read before the desktop opens.
const SHELL_BOOT_READY_HOLD_MS: u64 = 240;
/// The scene never outlasts this, whatever the boot does.
const SHELL_BOOT_MAX_MS: u64 = 3_500;

/// Values on their way from one snapshot to the next.
struct ShellMotion {
    timing: AnimationTiming,
    prev: ShellSnapshotV1,
    next: ShellSnapshotV1,
    started_ms: u64,
    /// The animating regions that differ between the two.
    regions: [bool; SHELL_REGION_COUNT],
    /// Frames drawn so far, for the measured pace.
    frames: u16,
}

/// How the motions of changed values ended, counted since boot: begun, run
/// for their whole time, ended early by input or a hidden window, and
/// replaced by the next refresh before they ended.
static MOTIONS: [core::sync::atomic::AtomicU32; 4] = [
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
];

fn count_motion(which: usize) {
    MOTIONS[which].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// `[begun, ran whole, ended early, replaced]` for the motions of changed
/// values since boot.
pub fn shell_motion_counts() -> [u32; 4] {
    core::array::from_fn(|at| MOTIONS[at].load(core::sync::atomic::Ordering::Relaxed))
}

/// The parts of the shell on their way from one layout to the next. The
/// layout they move to is `ShellSurfaceState::shown`.
struct ShellSlide {
    passage: Option<Passage>,
    from: ShellLayoutV1,
    painted: ShellLayoutV1,
    started_ms: u64,
    /// Frames drawn so far and when the first one was, for the measured
    /// pace.
    frames: u16,
    first_frame_ms: u64,
}

impl ShellSlide {
    fn city<'a>(&'a self, to: &'a ShellLayoutV1) -> &'a ShellLayoutV1 {
        if to.view == shell::ShellViewV1::City {
            to
        } else {
            &self.from
        }
    }
}

/// What the refresh needs to know about Dawn's surface between frames.
struct ShellSurfaceState {
    boot_base: Option<BootBase>,
    backdrop_changed: bool,
    boot: ShellBoot,
    motion: Option<ShellMotion>,
    slide: Option<ShellSlide>,
    assembly: Option<ShellAssembly>,
    replay: Option<ShellReplay>,
    fx: Option<ShellFxRun>,
    /// Layout of the last full render; `None` when the surface shows the
    /// compact fallback or nothing yet.
    shown: Option<ShellLayoutV1>,
    /// Static layer for `shown`. Empty until the first refresh builds it, so
    /// the first frame pays for neither the buffer nor the copy.
    base: alloc::vec::Vec<u32>,
    /// Off-screen frame for incremental refreshes; only the changed part of
    /// each redrawn region is copied back and damaged.
    scratch: alloc::vec::Vec<u32>,
    /// Snapshot whose values `scratch` holds; `None` makes the next refresh
    /// rebuild every region from the base layer.
    scratch_snapshot: Option<ShellSnapshotV1>,
    /// A complete camera frame retained as GPU commands. While this is
    /// present scratch_snapshot is empty: software has no current pixels.
    retained_city: Option<ShellSnapshotV1>,
}

static SHELL_SURFACE: crate::util::sync::Mutex<ShellSurfaceState> =
    crate::util::sync::Mutex::new(ShellSurfaceState {
        boot_base: None,
        backdrop_changed: false,
        boot: ShellBoot::Pending,
        motion: None,
        slide: None,
        assembly: None,
        replay: None,
        fx: None,
        shown: None,
        base: alloc::vec::Vec::new(),
        scratch: alloc::vec::Vec::new(),
        scratch_snapshot: None,
        retained_city: None,
    });

impl ShellSurfaceState {
    fn frame(&self) -> Option<&ShellSnapshotV1> {
        self.motion
            .as_ref()
            .map(|m| &m.next)
            .or(self.retained_city.as_ref())
            .or(self.scratch_snapshot.as_ref())
    }

    fn retain_city(&mut self, layout: &ShellLayoutV1, frame: &ShellSnapshotV1) -> bool {
        if layout.view != shell::ShellViewV1::City
            || frame.ui.view != layout.view
            || frame.ui.palette.is_some()
            || frame.ui.edit
            || self.motion.is_some()
            || self.assembly.is_some()
            || !crate::drivers::virtio_gpu::can_start_dawn_ink()
        {
            return false;
        }
        self.retained_city = Some(*frame);
        self.scratch_snapshot = None;
        true
    }

    /// The window's surface stays the real 2D desktop. Scratch holds the
    /// current software camera until the compositor has drawn every window.
    fn paint_software_passage(&mut self, layout: &ShellLayoutV1, frame: ShellSnapshotV1) {
        self.scratch.copy_from_slice(&self.base);
        shell::render_shell_values(&mut self.scratch, layout, &frame);
        self.scratch_snapshot = Some(frame);
    }

    fn restore_city(&mut self, buf: &mut [u32], layout: &ShellLayoutV1) -> bool {
        let len = self.scratch.len();
        if self.base.len() != len || buf.len() < len || len != layout.w as usize * layout.h as usize
        {
            return false;
        }
        if let Some(slide) = self.slide.as_ref()
            && slide.passage.is_some()
            && let Some(frame) = self.retained_city.take()
        {
            // A lost GPU, rejected scene or oversized brush record must
            // materialize this very sample and keep the desktop for reversal.
            let city = *slide.city(layout);
            self.paint_software_passage(&city, frame);
            return true;
        }
        if layout.view != shell::ShellViewV1::City {
            return false;
        }
        let Some(frame) = self.retained_city.take() else {
            return false;
        };
        self.scratch.copy_from_slice(&self.base);
        shell::render_shell_values(&mut self.scratch, layout, &frame);
        buf[..len].copy_from_slice(&self.scratch);
        self.scratch_snapshot = Some(frame);
        true
    }
}

/// Called under the compositor's window lock before a software composition.
/// A failed scene allocation must not reveal the camera from an older frame.
pub(crate) fn restore_spatial_pixels(win: &Window) -> bool {
    if win.id != 6 {
        return false;
    }
    let mut state = SHELL_SURFACE.lock();
    if state.retained_city.is_none() {
        return false;
    }
    let Some(layout) = state.shown else {
        return false;
    };
    if (layout.w, layout.h) != (win.surf_w, win.surf_h) {
        return false;
    }
    let Some(dest) = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h) else {
        return false;
    };
    state.restore_city(dest, &layout)
}

/// The desk the shell is now: its sky follows the desktop's clock.
fn desk_now(ui: &shell::ShellUiV1) -> Option<shell::ShellDeskV1> {
    ui.desk.then(|| {
        shell::ShellDeskV1::at(
            crate::ui::shell_feed::wall_clock_s(),
            shell::shell_config().utc_offset_min,
            shell::shell_dock_room(&shell::shell_config().dock),
        )
    })
}

fn dawn_shell_layout(w: usize, h: usize) -> Option<ShellLayoutV1> {
    let console = crate::ui::terminal::surface_console_visible()
        && !crate::ui::shell_feed::dedicated_terminal_window();
    // The work area shows the view the user picked; only the terminal view
    // has the terminal's grid.
    let ui = shell::shell_ui();
    crate::ui::terminal::dawn_shell_layout(w, h, console).map(|layout| {
        layout
            .with_chrome(window_chrome())
            .with_desk(desk_now(&ui))
            .with_panes(ui.panes)
            .with_view(ui.view)
            .with_cinema(ui.spatial.cinema && !ui.edit)
            .with_dock(&super::panel_dock::requests())
    })
}

/// True when the surface has room for these panes.
pub fn shell_panes_fit(panes: shell::ShellPanesV1) -> bool {
    // Not knowing the surface is no reason to end a split.
    let Some(shown) = shell_shown_layout() else {
        return true;
    };
    let console = crate::ui::terminal::surface_console_visible()
        && !crate::ui::shell_feed::dedicated_terminal_window();
    crate::ui::terminal::dawn_shell_layout(shown.w as usize, shown.h as usize, console).is_some_and(
        |layout| {
            layout
                .with_chrome(window_chrome())
                .with_desk(desk_now(&shell::shell_ui()))
                .with_panes(Some(panes))
                .paned()
        },
    )
}

/// Terminal writes share the window lock with the renderer. Use the grid whose
/// pixels have already been installed, even when a newer config is pending.
pub fn shell_painted_terminal(w: i32, h: i32) -> Option<ShellRect> {
    SHELL_SURFACE
        .lock()
        .shown
        .filter(|shown| shown.w == w && shown.h == h)?
        .term
}

/// The shell owns every point where its visible surface has no terminal.
/// Follow the frame actually presented during a layout transition.
pub fn shell_terminal_cell(w: i32, h: i32, x: i32, y: i32) -> Option<(usize, usize, usize)> {
    let state = SHELL_SURFACE.lock();
    if !matches!(state.boot, ShellBoot::Done)
        || state.slide.as_ref().is_some_and(|s| s.passage.is_some())
    {
        return None;
    }
    let shown = state
        .slide
        .as_ref()
        .map(|s| &s.painted)
        .or(state.shown.as_ref())?;
    if (shown.w, shown.h) != (w, h) {
        return None;
    }
    shown.terminal_cell_at(x, y)
}

/// The part of the shell at screen point (`x`, `y`) now.
pub fn shell_part_at(x: i32, y: i32) -> shell::ShellHitV1 {
    shell_hit_at(x, y, &shell::shell_ui())
}

/// The part of the shell at screen point (`x`, `y`) in the state `ui`, when
/// Dawn is the topmost window there and that part is on screen. A clipped
/// or covered part never receives an invisible hit.
fn shell_hit_at(x: i32, y: i32, ui: &shell::ShellUiV1) -> shell::ShellHitV1 {
    shell_contact_at(x, y, ui, None).0
}

fn shell_contact_at(
    x: i32,
    y: i32,
    ui: &shell::ShellUiV1,
    press_ms: Option<u64>,
) -> (shell::ShellHitV1, Option<shell::ShellPressV1>) {
    let mut hit = shell::ShellHitV1::None;
    let mut ripple = None;
    // A carried tab is the shell's from press to release, whatever window
    // it is carried over.
    // A carried panel keeps its target under a window that floats over
    // the column, like a carried tab or boundary.
    let carrying = matches!(
        ui.pressed,
        shell::ShellHitV1::Tab(_)
            | shell::ShellHitV1::Divider(_)
            | shell::ShellHitV1::Scroll
            | shell::ShellHitV1::Header(_)
    );
    // An open sheet has every press, also where windows lie in view under it.
    let covered = ui.palette.is_none()
        && (crate::ui::compositor::topmost_at(x, y) != Some(6)
            || crate::ui::shell_welcome::is_open()
            || crate::ui::shell_bar::covers(x, y));
    if !carrying && covered {
        return (hit, None);
    }
    // What the surface shows, in the pointer state asked about.
    let mut snap = crate::ui::shell_feed::snapshot();
    snap.ui = *ui;
    crate::ui::compositor::with_window_mut(6, |w| {
        let state = SHELL_SURFACE.lock();
        let cr = w.client_rect();
        let (px, py) = (x - cr.x, y - cr.y);
        let visible = match state.boot {
            ShellBoot::Done => true,
            ShellBoot::Pending | ShellBoot::Scene { .. } | ShellBoot::Assemble { .. } => false,
        };
        let painted = state.slide.as_ref().map(|s| s.painted).or(state.shown);
        if state.slide.as_ref().is_some_and(|s| s.passage.is_some()) {
            hit = shell::ShellHitV1::Sheet;
            return false;
        }
        let mut can_pick = false;
        if ui.view == shell::ShellViewV1::City {
            complete_spatial_present();
            if let Some(last) = shell::spatial::pace::visible()
                && last.navigation.world == ui.spatial.world
            {
                // An input can request a different pose before the previous
                // frame completes. Pick using a single visible camera/time.
                snap.anim_ms = last.at_ms;
                snap.ui.spatial = last.navigation;
                can_pick = true;
            }
        }
        if visible && let Some(shown) = painted {
            hit = shell::shell_hit(&shown, &snap, px, py);
            ripple = press_ms.and_then(|ms| shell::ShellPressV1::ripple(&shown, hit, px, py, ms));
            if !can_pick
                && matches!(
                    hit,
                    shell::ShellHitV1::Spatial(shell::spatial::Action::Focus(_))
                )
            {
                hit = shell::ShellHitV1::Sheet;
            }
        }
        false
    });
    (hit, ripple)
}

/// Where the screen's (`x`, `y`) lies on the shell's surface.
pub fn shell_surface_point(x: i32, y: i32) -> Option<(i32, i32)> {
    let mut at = None;
    crate::ui::compositor::with_window_mut(6, |w| {
        let cr = w.client_rect();
        at = Some((x - cr.x, y - cr.y));
        false
    });
    at
}

/// `ui` with the pointer at the screen's (`x`, `y`) given to the parts view
/// while it is shown: its samples follow where the pointer is and where a
/// press went down (`shell_parts_pointer`).
fn parts_pointed(ui: shell::ShellUiV1, x: i32, y: i32) -> shell::ShellUiV1 {
    if ui.view != shell::ShellViewV1::Parts || ui.parts.is_none() {
        return ui;
    }
    let now = if shell::shell_config().motion {
        crate::orchestrator::monotonic_ms().max(1)
    } else {
        0
    };
    shell::shell_parts_pointer(ui, shell_surface_point(x, y), now)
}

/// The layout the surface shows, for callers that damage a part of it.
pub fn shell_shown_layout() -> Option<ShellLayoutV1> {
    SHELL_SURFACE.try_lock()?.shown
}

/// Gives the left button to the part of the shell it went down on, through
/// release: a tool, a hide or tray button or a palette entry acts when it
/// is released where it was pressed, and a card header carries its panel to
/// the card it is released over. `edges` are the gestures the pointer
/// router gave the shell (`ui::pointer`); `lost` says edges were lost, so
/// what is held is no longer known. Also follows the pointer for hover.
/// Returns true while the shell holds a part.
pub fn shell_panel_pointer(edges: &crate::ui::pointer::Edges, lost: bool) -> bool {
    use core::sync::atomic::{AtomicI32, AtomicU64, Ordering};
    use shell::ShellHitV1;
    /// Composition the press saw; a release against another one does nothing.
    static PRESS_GENERATION: AtomicU64 = AtomicU64::new(0);
    static LAST_X: AtomicI32 = AtomicI32::new(i32::MIN);
    static LAST_Y: AtomicI32 = AtomicI32::new(i32::MIN);

    let before = shell::shell_ui();
    let mut ui = before;
    if lost {
        // Transitions were lost: what is held is no longer known.
        ui.pressed = ShellHitV1::None;
        crate::ui::shell_palette::settle(before, ui, false);
        return before.pressed != ShellHitV1::None;
    }
    // While the palette is open the shell owns every press.
    let mut consumed = ui.pressed != ShellHitV1::None;
    let mut composed = false;
    let mut signed = None;
    let acted = !edges.is_empty();
    for &(x, y, down) in edges {
        if !down && ui.pressed == ShellHitV1::None {
            continue;
        }
        let generation = shell::shell_config_generation();
        let press_ms =
            (down && shell::shell_config().motion).then(crate::orchestrator::monotonic_ms);
        let (hit, ripple) = shell_contact_at(x, y, &ui, press_ms);
        if down {
            if let Some(wave) = ripple {
                ui.ripple = Some(wave);
            }
            ui.pressed = match hit {
                ShellHitV1::Card(_) => ShellHitV1::None,
                part => part,
            };
            PRESS_GENERATION.store(generation, Ordering::Relaxed);
            *CARRY_PRESS.lock() = (x, y);
            consumed |= ui.pressed != ShellHitV1::None;
            ui = parts_pointed(ui, x, y);
            continue;
        }
        if PRESS_GENERATION.load(Ordering::Relaxed) != generation {
            ui.pressed = ShellHitV1::None;
            continue;
        }
        let cfg = shell::shell_config();
        // Where the press came up, for a sample that takes a drag.
        ui = parts_pointed(ui, x, y);
        if let ShellHitV1::Sign(sign) = hit
            && ui.pressed == hit
        {
            signed = Some(sign);
        }
        let outcome = shell::shell_release(cfg, ui, hit);
        ui = outcome.ui;
        // Picking an entry of the open palette is the palette's doing,
        // whether a key or the pointer picked it.
        let source = match hit {
            ShellHitV1::PaletteRow(_) => shell::ShellChangeSourceV1::Palette,
            ShellHitV1::SettingsSection(_)
            | ShellHitV1::SettingsFound(_)
            | ShellHitV1::SettingsRow(_)
            | ShellHitV1::SettingsPick(..)
            | ShellHitV1::SettingsStep(..)
            | ShellHitV1::SettingsButton(_) => shell::ShellChangeSourceV1::Settings,
            _ => shell::ShellChangeSourceV1::Pointer,
        };
        composed |= crate::ui::shell_palette::carry_out(cfg, &outcome, source);
    }
    // Hover follows the pointer, and is looked up only when it moved or the
    // shell changed under it.
    let (cx, cy) = crate::drivers::framebuffer::cursor_xy_px();
    let (cx, cy) = (cx as i32, cy as i32);
    let moved = LAST_X.swap(cx, Ordering::Relaxed) != cx;
    let moved = (LAST_Y.swap(cy, Ordering::Relaxed) != cy) || moved;
    if moved || acted {
        ui.hover = shell_hit_at(cx, cy, &ui);
        ui = parts_pointed(ui, cx, cy);
    }
    // The held scrollbar shows the lines at the pointer's height as it
    // moves, from the press on.
    if ui.pressed == ShellHitV1::Scroll
        && let ShellHitV1::ScrollTo(back) = ui.hover
    {
        crate::ui::terminal::surface_scroll_history_to(usize::from(back));
    }
    // A number held in the settings is what the pointer stands at, from the
    // press on.
    if (moved || acted)
        && matches!(ui.pressed, ShellHitV1::SettingsPick(..))
        && let Some(layout) = shell_shown_layout()
        && let Some((x, _)) = shell_surface_point(cx, cy)
    {
        let cfg = shell::shell_config();
        if let Some(outcome) = shell::shell_settings_dragged(&layout, cfg, ui, x) {
            ui = outcome.ui;
            let source = shell::ShellChangeSourceV1::Settings;
            composed |= crate::ui::shell_palette::carry_out(cfg, &outcome, source);
            PRESS_GENERATION.store(shell::shell_config_generation(), Ordering::Relaxed);
        }
    }
    // What happened to a panel's grip, for its dots to move from.
    ui = shell::shell_grip_moment(
        &before,
        ui,
        crate::orchestrator::monotonic_ms(),
        shell::shell_config().motion,
    );
    crate::ui::shell_palette::settle(before, ui, composed);
    if composed {
        // The layout changed: what is under the pointer now is another part.
        let mut after = shell::shell_ui();
        after.hover = shell_hit_at(cx, cy, &after);
        crate::ui::shell_palette::settle(shell::shell_ui(), after, false);
    }
    if let Some(sign) = signed {
        crate::ui::shell_bar::pressed(sign);
    }
    consumed
}

/// Where the left button last went down on the shell, on the screen: a
/// carried tab or header follows the pointer by how far it moved from here.
static CARRY_PRESS: crate::util::sync::Mutex<(i32, i32)> = crate::util::sync::Mutex::new((0, 0));

/// How far the pointer moves from the press before what it holds shows as
/// carried, so that a click shows no ghost.
const CARRY_SLOP: i32 = 4;

/// What the compositor shows of the carry in progress, and what for: its
/// images are drawn again only when what they show changes.
struct CarryShown {
    /// The pointer state and the layout the carry was worked out for.
    from: Option<(shell::ShellUiV1, ShellLayoutV1)>,
    carry: Option<shell::ShellCarryV1>,
    ghost: Option<(
        shell::ShellCarryKindV1,
        i32,
        i32,
        shell::ShellThemeV1,
        shell::ShellRgbV1,
    )>,
    zone: Option<(i32, i32, shell::ShellThemeV1, shell::ShellRgbV1)>,
}

static CARRY_SHOWN: crate::util::sync::Mutex<CarryShown> =
    crate::util::sync::Mutex::new(CarryShown {
        from: None,
        carry: None,
        ghost: None,
        zone: None,
    });

/// Places what the pointer carries over the shell for the frame about to
/// be drawn: the ghost of a carried tab or header where the pointer has
/// taken it, the line a carried boundary would take, and the part of a
/// pane a carried tab would go to. Called by the compositor once per drawn
/// frame; an image is drawn only when what is carried or the zone
/// changes, and a move of the pointer only moves the pieces.
pub fn shell_carry_follow() {
    use crate::ui::compositor::{CARRY_GHOST, CARRY_ZONE, set_carry_piece};
    let ui = shell::shell_ui();
    let carrying = matches!(
        ui.pressed,
        shell::ShellHitV1::Tab(_) | shell::ShellHitV1::Header(_) | shell::ShellHitV1::Divider(_)
    );
    let mut shown = CARRY_SHOWN.lock();
    let (layout, origin) = match (carrying, shell_shown_layout(), *SHELL_PIXELS.lock()) {
        (true, Some(layout), Some((_, _, _, ox, oy))) => (layout, (ox, oy)),
        _ => {
            if shown.from.take().is_some() || shown.ghost.is_some() || shown.zone.is_some() {
                *shown = CarryShown {
                    from: None,
                    carry: None,
                    ghost: None,
                    zone: None,
                };
                drop(shown);
                set_carry_piece(CARRY_GHOST, None, None);
                set_carry_piece(CARRY_ZONE, None, None);
            }
            return;
        }
    };
    let snapshot = || {
        let mut snap = crate::ui::shell_feed::snapshot();
        snap.ui = ui;
        snap
    };
    let mut snap = None;
    if shown.from != Some((ui, layout)) {
        let now = snapshot();
        shown.carry = shell::shell_carry(&layout, &now);
        shown.from = Some((ui, layout));
        snap = Some(now);
    }
    let carry = shown.carry;
    let (px, py) = crate::drivers::framebuffer::cursor_xy_px();
    let (px, py) = (px as i32, py as i32);
    let press = *CARRY_PRESS.lock();
    let travelled = (px - press.0).abs().max((py - press.1).abs()) > CARRY_SLOP;
    // The ghost: what is carried, where the pointer took it; a boundary's
    // line where the split would put it.
    match carry.filter(|c| !c.follows || travelled) {
        None => {
            if shown.ghost.take().is_some() {
                set_carry_piece(CARRY_GHOST, None, None);
            }
        }
        Some(c) => {
            let (dx, dy) = if c.follows {
                (px - press.0, py - press.1)
            } else {
                (0, 0)
            };
            let at = (origin.0 + c.ghost.x + dx, origin.1 + c.ghost.y + dy);
            let key = (c.kind, c.ghost.w, c.ghost.h, layout.theme, layout.accent);
            if shown.ghost == Some(key) {
                set_carry_piece(CARRY_GHOST, Some(at), None);
            } else {
                let now = snap.get_or_insert_with(snapshot);
                match shell::render_carry_ghost(&layout, now, &c) {
                    Some(image) => {
                        shown.ghost = Some(key);
                        set_carry_piece(CARRY_GHOST, Some(at), Some(image));
                    }
                    None => {
                        shown.ghost = None;
                        set_carry_piece(CARRY_GHOST, None, None);
                    }
                }
            }
        }
    }
    // The zone: the part of a pane a carried tab would go to.
    match carry.and_then(|c| c.zone) {
        None => {
            if shown.zone.take().is_some() {
                set_carry_piece(CARRY_ZONE, None, None);
            }
        }
        Some(zone) => {
            let at = (origin.0 + zone.x, origin.1 + zone.y);
            let key = (zone.w, zone.h, layout.theme, layout.accent);
            if shown.zone == Some(key) {
                set_carry_piece(CARRY_ZONE, Some(at), None);
            } else {
                match shell::render_carry_zone(&layout, zone.w, zone.h) {
                    Some(image) => {
                        shown.zone = Some(key);
                        set_carry_piece(CARRY_ZONE, Some(at), Some(image));
                    }
                    None => {
                        shown.zone = None;
                        set_carry_piece(CARRY_ZONE, None, None);
                    }
                }
            }
        }
    }
}

pub fn end_shell_animation() {
    let mut state = SHELL_SURFACE.lock();
    state.boot_base = None;
    state.boot = ShellBoot::Done;
    state.assembly = None;
    state.replay = None;
    state.motion = None;
    state.scratch_snapshot = None;
    state.retained_city = None;
    drop(state);
    shell_release_terminal();
}

/// Lets the terminal draw again, unless something still lies over it,
/// moves it or stands in its place: the open palette, a layout on its way
/// to the next one, or another view in the work area. A tile and the home
/// are such views for the first terminal, which has its place there; a
/// terminal in a window of its own draws in that window, and a tile may be
/// it.
pub fn shell_release_terminal() {
    let ui = shell::shell_ui();
    let in_view = match ui.view {
        shell::ShellViewV1::Terminal => true,
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        shell::ShellViewV1::Reader => false,
        shell::ShellViewV1::Tile | shell::ShellViewV1::Home => {
            crate::ui::terminal::active_session() != 0
        }
        shell::ShellViewV1::Windows
        | shell::ShellViewV1::System
        | shell::ShellViewV1::Processes
        | shell::ShellViewV1::Task
        | shell::ShellViewV1::City
        | shell::ShellViewV1::Settings
        | shell::ShellViewV1::Updates
        | shell::ShellViewV1::Parts => false,
    };
    if ui.palette.is_some() || !in_view {
        return;
    }
    {
        let state = SHELL_SURFACE.lock();
        if state.slide.is_some() || state.fx.is_some() {
            return;
        }
    }
    crate::ui::terminal::surface_hold(false);
}

/// Another terminal became the active one: whether it may draw is decided
/// anew, as under a tile and at home only the first one may not.
pub fn shell_terminal_switched() {
    if matches!(
        shell::shell_ui().view,
        shell::ShellViewV1::Tile | shell::ShellViewV1::Home
    ) && crate::ui::terminal::active_session() == 0
    {
        crate::ui::terminal::surface_hold(true);
    } else {
        shell_release_terminal();
    }
}

/// Size of the surface the shell was last laid out on and whether the
/// console was inside it; `None` while the shell is not shown.
pub fn shell_shown_size() -> Option<(usize, usize, bool)> {
    let state = SHELL_SURFACE.try_lock()?;
    let shown = state.shown?;
    Some((
        shown.w.max(0) as usize,
        shown.h.max(0) as usize,
        shown.term.is_some(),
    ))
}

pub fn shell_backdrop_changed() {
    SHELL_SURFACE.lock().backdrop_changed = true;
}

/// Other code draws the shell from now on: nothing drawn before is current,
/// even where what it shows did not change.
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
pub(crate) fn shell_code_changed() {
    let mut state = SHELL_SURFACE.lock();
    state.backdrop_changed = true;
    state.scratch_snapshot = None;
    drop(state);
    *INK_CACHE.lock() = None;
}

struct ShellInkCache {
    layout: ShellLayoutV1,
    snapshot: ShellSnapshotV1,
    motion: Option<(u64, u32)>,
    backdrop: u64,
    frame: crate::drivers::virtio_gpu::DawnInkFrame,
    sky: Option<shell::ShellDrawList>,
    resident: bool,
}
static INK_CACHE: crate::util::sync::Mutex<Option<alloc::boxed::Box<ShellInkCache>>> =
    crate::util::sync::Mutex::new(None);

pub(crate) fn shell_ink_frame(win: &Window) -> Option<crate::drivers::virtio_gpu::DawnInkFrame> {
    use crate::drivers::virtio_gpu::{self, DawnBackdrop, DawnBootImage, DawnInkFrame};
    if !virtio_gpu::dawn_boot_available(shell::INK_ATLAS_WIDTH, 1) {
        return None;
    }
    let state = SHELL_SURFACE.lock();
    if state.boot != ShellBoot::Done || state.fx.is_some() || state.assembly.is_some() {
        return None;
    }
    let to = state.shown.as_ref()?;
    let (layout, passage) = match state.slide.as_ref() {
        Some(slide) => {
            state.retained_city.as_ref()?;
            if virtio_gpu::ink_needs_reference() {
                return None;
            }
            (slide.city(to), Some(slide.passage?.strength()))
        }
        None => (to, None),
    };
    if layout.w != win.surf_w || layout.h != win.surf_h {
        return None;
    }
    let m = state.motion.as_ref();
    let snapshot = state.frame()?;
    let clock = m.map(|m| {
        let elapsed = crate::orchestrator::monotonic_ms().saturating_sub(m.started_ms);
        (
            m.started_ms,
            (elapsed.min(shell::SHELL_MOTION_MS) * 1000 / shell::SHELL_MOTION_MS) as u32,
        )
    });
    let source = virtio_gpu::dawn_backdrop();
    let generation = source.as_ref().map_or(0, |s| s.generation);
    let reference_needed = virtio_gpu::ink_needs_reference();
    let resident = layout.view == shell::ShellViewV1::City
        && !reference_needed
        && virtio_gpu::resident_city_geometry(layout.w, layout.h);
    let mut cache = INK_CACHE.lock();
    let client = win.client_rect();
    let dest = [client.x, client.y, win.surf_w, win.surf_h];
    if let Some(hit) = cache.as_ref().filter(|v| {
        v.layout == *layout
            && v.snapshot == *snapshot
            && v.motion == clock
            && v.resident == resident
            && v.frame.reference.is_some() == reference_needed
            && v.frame.passage == passage
            && v.backdrop == generation
    }) {
        let mut frame = hit.frame.clone();
        frame.material.shell = dest;
        return Some(frame);
    }
    let source = source
        .as_ref()
        .map(|t| (DawnBackdrop::SIDE, t.pixels.as_slice()));
    let motion = if let (Some(m), Some((_, q))) = (m, clock) {
        shell::ShellFrameMotion {
            previous: Some(&m.prev),
            regions: &m.regions,
            permille: q,
        }
    } else {
        shell::ShellFrameMotion::REST
    };
    // The ink owner also owns the static brushes, so a live code change
    // drops both. Record reference frames from scratch.
    let sky = cache
        .as_mut()
        .filter(|v| !reference_needed && v.layout == *layout && v.backdrop == generation)
        .and_then(|v| v.sky.take());
    let mut list = match sky {
        Some(list) => list,
        None => shell::ShellDrawList::new(
            usize::try_from(layout.w).ok()?,
            usize::try_from(layout.h).ok()?,
        ),
    };
    list.resident_world = resident;
    let mut list =
        shell::shell_draw_list_onto(list, layout, snapshot, source, motion, None, |_| true)?;
    let atlas_width = list.atlas_width();
    if layout.cinema && list.world.is_some() && list.atlas.is_empty() {
        // The shared shell shader still needs a valid sampler when the
        // cinematic frame contains no glyphs, icons or backdrop.
        list.atlas.try_reserve_exact(atlas_width).ok()?;
        list.atlas.resize(atlas_width, 0);
    }
    let rows = list.atlas.len() / atlas_width;
    if list.brushes.is_empty() || rows == 0 || !virtio_gpu::dawn_boot_available(atlas_width, rows) {
        return None;
    }
    let reference = if reference_needed {
        let mut pixels = alloc::vec::Vec::new();
        let n = list.width.checked_mul(list.height)?;
        pixels.try_reserve_exact(n).ok()?;
        pixels.resize(n, 0);
        if !list.render_ink_reference(&mut pixels, layout.theme) {
            return None;
        }
        Some(alloc::sync::Arc::new(pixels))
    } else {
        None
    };
    // Keep the GPU material resident when a new camera only moved brushes.
    // A layout key alone cannot guarantee the glyph pixels are identical.
    let scene = if reference.is_none() {
        list.prepare_scene(passage.is_some())
            .map(|range| list.occlude_sky(range))
    } else {
        None
    };
    if resident && list.world.is_some() && scene.is_none() {
        return None;
    }
    let world = scene
        .and(list.world)
        .map(|view| virtio_gpu::DawnProjection {
            layer: view.layer,
            covers_shell: scene.is_some_and(|range| list.covers_shell(range)),
            area: view.area,
            camera: view.camera,
            wake: view.wake(&snapshot.ui.spatial, snapshot.anim_ms),
        });
    let vertices = alloc::sync::Arc::new(match passage {
        Some(q) => list.passage_vertices(q)?,
        None => list.native_vertices()?,
    });
    let sky = if reference_needed {
        None
    } else {
        list.take_sky()
    };
    // Only the day camera needs the atlas extension. A missing tier leaves
    // the ordinary ink material intact and the sky shader draws the horizon.
    let extension = if world.is_some_and(|view| view.layer == 4) {
        let prior = cache
            .as_ref()
            .and_then(|v| v.frame.clouds.map(|band| (band, &v.frame.material.pixels)));
        virtio_gpu::CloudBand::prepare(
            &list.atlas,
            atlas_width,
            prior,
            virtio_gpu::dawn_boot_available,
        )
    } else {
        None
    };
    let (atlas_width, rows, pixels, clouds) = if let Some((band, pixels)) = extension {
        (band.width(), band.rows(), pixels, Some(band))
    } else {
        let pixels = match cache.as_ref().map(|v| &v.frame.material.pixels) {
            Some(resident) if resident.as_slice() == list.atlas.as_slice() => resident.clone(),
            _ => alloc::sync::Arc::new(list.atlas),
        };
        (atlas_width, rows, pixels, None)
    };
    let frame = DawnInkFrame {
        cinema: layout.cinema,
        scene,
        world,
        clouds,
        passage,
        vertices,
        trail: alloc::vec::Vec::new(),
        hole: layout
            .term
            .filter(|_| !crate::ui::terminal::surface_held())
            .map_or([0; 4], |r| [r.x, r.y, r.right(), r.bottom()]),
        material: DawnBootImage {
            texture_width: atlas_width,
            pixels,
            shell: dest,
            band_y: 0,
            band_height: rows as i32,
            uniforms: [0.; 48],
        },
        reference,
    };
    *cache = Some(alloc::boxed::Box::new(ShellInkCache {
        layout: *layout,
        snapshot: *snapshot,
        motion: clock,
        backdrop: generation,
        resident,
        sky,
        frame: frame.clone(),
    }));
    Some(frame)
}

fn render_product_shell_base(buf: &mut [u32], layout: &ShellLayoutV1) {
    use crate::drivers::virtio_gpu::{DawnBackdrop, dawn_backdrop};
    let texture = cfg!(feature = "dawn-virgl").then(dawn_backdrop).flatten();
    shell::render_shell_base_with_backdrop(
        buf,
        layout,
        texture
            .as_ref()
            .map(|t| (DawnBackdrop::SIDE, t.pixels.as_slice())),
    );
    if let Some(t) = texture {
        crate::drivers::virtio_gpu::activate_dawn_desktop(t.generation);
        use libos_common::display_size::DisplaySize;
        static REPORTED: crate::util::sync::Mutex<Option<(u64, DisplaySize)>> =
            crate::util::sync::Mutex::new(None);
        let reported = *REPORTED.lock();
        let size = DisplaySize::new(layout.w as u32, layout.h as u32)
            .filter(|size| size.has_dawn_margin());
        if let Some(size) = size
            && layout.takes_dawn_backdrop()
            && reported != Some((t.generation, size))
            && crate::trace::klog2::emit_dawn_backdrop_drawn(&abi::klog2::KlogDawnBackdropDrawnV2 {
                generation: t.generation,
                blit_fence: t.blit_fence,
                readback_fence: t.readback_fence,
                texture_width: DawnBackdrop::SIDE as u32,
                texture_height: DawnBackdrop::SIDE as u32,
                surface_width: layout.w as u32,
                surface_height: layout.h as u32,
                texture_sha256: t.digest,
                // Project the checked GPU readback before CPU panels and text.
                margin_rgb_sha256: {
                    use sha2::{Digest, Sha256};
                    let mut hash = Sha256::new();
                    let mirror = !layout.side.is_empty() && layout.side.x < layout.main.x;
                    for i in size.dawn_margin_texels(DawnBackdrop::SIDE, mirror) {
                        hash.update([t.pixels[i + 2], t.pixels[i + 1], t.pixels[i]]);
                    }
                    hash.finalize().into()
                },
            })
        {
            *REPORTED.lock() = Some((t.generation, size));
        }
    }
}

/// The static layer in a new buffer, or `None` without memory for it.
fn shell_base_pixels(layout: &ShellLayoutV1, len: usize) -> Option<alloc::vec::Vec<u32>> {
    let mut pixels = alloc::vec::Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0);
    render_product_shell_base(&mut pixels, layout);
    Some(pixels)
}

/// Compose the shell and restore the independent terminal grid.
fn render_dawn_surface(buf: &mut [u32], w: usize, h: usize, phase: u16, fresh: bool) -> bool {
    let layout = dawn_shell_layout(w, h);
    crate::ui::shell_feed::set_shell_active(layout.is_some());
    let Some(layout) = layout else {
        // Too small for the shell: the compact surface with the console pane,
        // and no boot scene.
        let mut state = SHELL_SURFACE.lock();
        state.shown = None;
        state.retained_city = None;
        state.slide = None;
        state.boot_base = None;
        state.boot = ShellBoot::Done;
        drop(state);
        crate::ui::terminal::surface_hold(false);
        let _ = crate::ui::dawn::render_dawn_zero_surface_with_phase(buf, w, h, phase);
        return true;
    };
    let len = w * h;
    if buf.len() < len {
        return false;
    }
    let snapshot = crate::ui::shell_feed::snapshot();
    let mut state = SHELL_SURFACE.lock();
    let previous_camera = state.retained_city.take();
    if state.fx.take().is_some() {
        // The surface is drawn anew: a window's arrival or leaving ends
        // here, and the window itself shows.
        SHELL_FX_VEIL.store(0, core::sync::atomic::Ordering::Relaxed);
        count_fx(2);
    }
    match state.boot {
        ShellBoot::Pending | ShellBoot::Scene { .. } if fresh => {
            // The first surface, or a new one while the scene plays: the
            // scene owns it and the terminal waits.
            let now_ms = crate::orchestrator::monotonic_ms();
            if state.boot == ShellBoot::Pending {
                state.boot = ShellBoot::Scene { started_ms: now_ms };
            }
            state.shown = None;
            drop(state);
            crate::ui::terminal::surface_hold(true);
            shell::render_shell_boot_frame(buf, w, h, &shell_boot_frame(now_ms), true);
            return true;
        }
        ShellBoot::Scene { .. } => return false,
        ShellBoot::Pending | ShellBoot::Assemble { .. } => {
            // A redraw outside the scene's own steps ends it here.
            state.boot_base = None;
            state.boot = ShellBoot::Done;
            state.assembly = None;
            state.replay = None;
            crate::ui::terminal::surface_hold(false);
        }
        ShellBoot::Done => {}
    }
    // The parts move to a new layout instead of jumping there. The surface
    // keeps showing the layout it has; `shell_slide_tick` draws the way. A
    // move that is still running jumps to its end first.
    let previous = state.slide.as_ref().and_then(|s| s.passage);
    let entering = layout.view == shell::ShellViewV1::City;
    if !fresh
        && snapshot.ui.palette.is_none()
        && shell::shell_config().motion
        && let Some(from) = state.shown
        && from.w == layout.w
        && from.h == layout.h
        && (from.view == shell::ShellViewV1::City) != entering
        && state.scratch.len() == len
        && state.base.len() == len
    {
        // Hold the desktop on its own surface throughout the journey. An
        // exit reconstructs it with the independent terminal grid. On a
        // reversal keep both the desktop and the last materialized camera.
        if previous.is_none() {
            if !entering {
                render_product_shell_base(&mut buf[..len], &layout);
                shell::render_shell_values(&mut buf[..len], &layout, &snapshot);
                if let Some(rect) = layout.term {
                    crate::ui::terminal::restore_shell_grid(&mut buf[..len], w, rect);
                }
            }
            state.scratch_snapshot = None;
            render_product_shell_base(&mut state.base, if entering { &layout } else { &from });
        } else {
            state.retained_city = previous_camera;
        }
        let started_ms = crate::orchestrator::monotonic_ms();
        state.slide = Some(ShellSlide {
            from,
            painted: from,
            started_ms,
            frames: 0,
            first_frame_ms: 0,
            passage: Some(Passage::new(entering, started_ms, previous)),
        });
        state.shown = Some(layout);
        state.backdrop_changed = true;
        state.motion = None;
        drop(state);
        crate::ui::terminal::surface_hold(true);
        return true;
    }
    let sliding = match state.shown {
        Some(prev)
            if !fresh
                && state.slide.is_none()
                && snapshot.ui.palette.is_none()
                && shell::shell_config().motion
                && shell::shell_layout_slides(&prev, &layout) =>
        {
            Some(prev)
        }
        _ => None,
    };
    if let Some(from) = sliding {
        state.slide = Some(ShellSlide {
            passage: None,
            from,
            painted: from,
            started_ms: crate::orchestrator::monotonic_ms(),
            frames: 0,
            first_frame_ms: 0,
        });
        state.shown = Some(layout);
        // The cached layers are of the layout before.
        state.backdrop_changed = true;
        state.scratch_snapshot = None;
        state.motion = None;
        drop(state);
        crate::ui::terminal::surface_hold(true);
        return true;
    }
    // A move that was still running ends here, at the layout drawn now.
    let superseded = state.slide.take().is_some();
    // A user-directed layout change must also work when the incremental
    // cache is absent. The terminal has its own backing grid.
    if state.base.len() == len {
        if state.shown != Some(layout) || state.backdrop_changed {
            render_product_shell_base(&mut state.base, &layout);
        }
        // A view selection (including with reduced motion) can go
        // straight to the same resident scene as an animated entry. Keep
        // a real backing for restore_city if that submission is rejected.
        state.motion = None;
        if !fresh && state.scratch.len() == len && state.retain_city(&layout, &snapshot) {
            state.shown = Some(layout);
            state.backdrop_changed = false;
            drop(state);
            if superseded {
                shell_release_terminal();
            }
            return true;
        }
        buf[..len].copy_from_slice(&state.base);
    } else {
        state.base.clear();
        render_product_shell_base(buf, &layout);
    }
    state.backdrop_changed = false;
    state.shown = Some(layout);
    // The surface now shows this render, not the scratch frame, so the next
    // refresh must compare every region.
    state.scratch_snapshot = None;
    state.motion = None;
    drop(state);
    shell::render_shell_values(&mut buf[..len], &layout, &snapshot);
    if let Some(rect) = layout.term {
        crate::ui::terminal::restore_shell_grid(buf, w, rect);
    }
    // The palette lies over the work area and the terminal's text; the
    // terminal is held while it is open.
    shell::render_shell_palette(&mut buf[..len], &layout, &snapshot);
    if entering && snapshot.ui.palette.is_none() {
        let mut state = SHELL_SURFACE.lock();
        if state.shown == Some(layout)
            && state.retained_city.is_none()
            && state.scratch.len() == len
            && state.slide.is_none()
        {
            // A full CPU render is a pickable frame too, including on a
            // device with no GPU and with reduced motion.
            state.scratch.copy_from_slice(&buf[..len]);
            state.scratch_snapshot = Some(snapshot);
        }
    }
    if superseded {
        shell_release_terminal();
    }
    true
}

/// True while the parts of the shell are moving to a new layout.
pub fn shell_sliding() -> bool {
    SHELL_SURFACE.lock().slide.is_some()
}

/// After the software compositor has drawn the desktop, windows and
/// chrome, blend the camera once. Carry pieces and cursor follow it.
pub(crate) fn paint_spatial_passage(win: &Window, client: Rect, limit: [i32; 2]) {
    let state = SHELL_SURFACE.lock();
    let Some(slide) = state.slide.as_ref() else {
        return;
    };
    let Some(passage) = slide.passage else { return };
    if state.retained_city.is_some()
        || state.scratch_snapshot.is_none()
        || (win.surf_w, win.surf_h) != (slide.from.w, slide.from.h)
    {
        return;
    }
    passage.over_desktop(
        &state.scratch,
        win.surf_w as usize,
        [client.x, client.y, client.w, client.h],
        limit,
        |x, y, span| {
            let w = span.len();
            fb::read_rect_argb8888(x, y, w as i32, 1, span, w)
        },
        |x, y, span| {
            fb::blit_argb8888_opaque(x, y, span.len() as i32, 1, span, span.len());
        },
    );
}

pub fn shell_crossing_space() -> bool {
    SHELL_SURFACE
        .lock()
        .slide
        .as_ref()
        .is_some_and(|s| s.passage.is_some())
}

pub fn shell_flying() -> bool {
    shell::active_navigation().is_some_and(|nav| nav.moving(crate::orchestrator::monotonic_ms()))
        && shell::shell_config().motion
        && crate::ui::shell_feed::shell_active()
}

/// Read the frame the surface owns, not the next requested camera. A
/// cursor-only present can reach here with the same sample as last time.
pub(crate) fn observe_spatial_present(ticks: u64, hz: u64, gpu: bool) {
    use crate::drivers::virtio_gpu;
    use shell::spatial::pace;
    let camera = {
        let state = SHELL_SURFACE.lock();
        state
            .frame()
            .filter(|s| {
                state.boot == ShellBoot::Done
                    && state.slide.is_none()
                    && state.fx.is_none()
                    && s.ui.view == shell::ShellViewV1::City
                    && s.ui.palette.is_none()
            })
            .map(|s| (s.ui.spatial, s.anim_ms))
    };
    // A legacy virtio 2D framebuffer presents pixels synchronously. Only
    // the Dawn desktop pipeline has an asynchronous, numbered submission.
    let gpu = gpu && virtio_gpu::dawn_desktop_active();
    let submitted = (gpu && camera.is_some())
        .then(virtio_gpu::submitted_dawn_draw)
        .flatten();
    let camera = camera.map(|(navigation, at_ms)| pace::Sample {
        navigation,
        at_ms,
        ink: gpu
            && if navigation.world == shell::spatial::World::Daybreak {
                navigation.matches_daybreak(at_ms, submitted.and_then(|draw| draw.projection))
            } else {
                virtio_gpu::dawn_ink_active()
            },
    });
    let id = submitted.map(|draw| draw.id);
    pace::presented(camera, gpu, id, ticks, hz);
    if id.is_some() {
        complete_spatial_present();
    }
}

pub(crate) fn complete_spatial_present() {
    if let Some(w) = crate::drivers::virtio_gpu::latest_dawn_submission() {
        shell::spatial::pace::completed(
            (w.generation, w.ordinal),
            w.fence,
            w.completed,
            w.counter_hz,
        );
    }
}

/// Ends a move to a new layout without drawing, for when the surface it
/// was drawn on is gone. The next full render shows the layout.
pub fn shell_slide_cancel() {
    let mut state = SHELL_SURFACE.lock();
    if state.slide.take().is_some_and(|s| s.passage.is_some()) {
        state.retained_city = None;
    }
    drop(state);
    shell_release_terminal();
}

/// Draws the next frame of the move to the new layout on Dawn (window #6);
/// `finish` jumps to its end. The whole surface is drawn, but only the
/// returned rectangles (surface-relative, an unused one empty) can show
/// other pixels than before. Returns `None` when nothing was drawn.
pub fn shell_slide_tick(win: &mut Window, finish: bool) -> Option<[ShellRect; 2]> {
    let buf = (win.id == 6 && win.surf_w > 0 && win.surf_h > 0)
        .then(|| surf_slice_mut(win.surf_off, win.surf_w, win.surf_h))
        .flatten();
    let Some(buf) = buf else {
        shell_slide_cancel();
        return None;
    };
    let (w, h) = (win.surf_w as usize, win.surf_h as usize);
    let len = w * h;
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let (Some(slide), Some(to)) = (state.slide.as_mut(), state.shown) else {
        state.slide = None;
        drop(guard);
        shell_release_terminal();
        return None;
    };
    let cover = shell::shell_slide_cover(&slide.from, &to);
    let elapsed = now_ms.saturating_sub(slide.started_ms);
    let fits = buf.len() >= len && to.w as usize == w && to.h as usize == h;
    let done = match slide.passage.as_mut() {
        Some(p) => {
            // A retained first frame may be waiting for geometry or shader
            // uploads. Account for that delay before advancing the camera.
            if slide.frames == 0 || (slide.frames == 1 && state.retained_city.is_some()) {
                p.resume(now_ms);
            }
            p.step(now_ms) || state.scratch.len() != len || state.base.len() != len
        }
        None => elapsed >= shell::SHELL_SLIDE_MS,
    };
    if finish || !fits || done {
        let (frames, first) = (slide.frames, slide.first_frame_ms);
        let enters_city =
            fits && !finish && slide.passage.is_some() && to.view == shell::ShellViewV1::City;
        state.slide = None;
        // The base during a passage already belongs to the city. Promote
        // the endpoint to a regular resident frame without a CPU flash.
        let retained = enters_city
            && state.base.len() == len
            && state.scratch.len() == len
            && state.retain_city(&to, &crate::ui::shell_feed::snapshot());
        if retained {
            state.backdrop_changed = false;
        }
        drop(guard);
        if frames > 0 {
            // The frame drawn now is the last one of the move.
            crate::ui::shell_feed::note_pace(true, frames + 1, now_ms.saturating_sub(first));
        }
        let drawn = retained || render_dawn_surface(buf, w, h, 0, false);
        shell_release_terminal();
        return drawn.then_some(cover);
    }
    if slide.frames == 0 {
        slide.first_frame_ms = now_ms;
    }
    slide.frames = slide.frames.saturating_add(1);
    if let Some(passage) = slide.passage {
        let city = *slide.city(&to);
        let mut snapshot = crate::ui::shell_feed::snapshot();
        snapshot.ui.view = shell::ShellViewV1::City;
        passage.apply(&mut snapshot.ui.spatial);
        let first = state.retained_city.is_none();
        if !crate::drivers::virtio_gpu::ink_needs_reference() && state.retain_city(&city, &snapshot)
        {
            if first {
                // Only the initial frame transfers the complete real
                // desktop. Later frames change the camera and opacity.
                return Some(cover);
            }
            return Some([INK_DAMAGE, ShellRect::EMPTY]);
        }
        state.retained_city = None;
        state.paint_software_passage(&city, snapshot);
        return Some(cover);
    }
    let permille = (elapsed * 1000 / shell::SHELL_SLIDE_MS) as u32;
    let between =
        shell::shell_layout_between(&slide.from, &to, shell::shell_slide_progress(permille));
    slide.painted = between;
    // A move that keeps the work area in place is drawn inside its cover
    // only: the ground comes from the spare frame, which holds the static
    // layer of the layout the move ends in, without its panels. Another
    // view than the terminal lies partly under the cover and is drawn whole.
    let whole =
        cover[0].w >= to.w || to.view != shell::ShellViewV1::Terminal || state.scratch.len() != len;
    if !whole {
        if slide.frames == 1 {
            let mut bare = to;
            bare.panels = [None; shell::SHELL_PANEL_KIND_COUNT];
            render_product_shell_base(&mut state.scratch, &bare);
        }
        let snapshot = crate::ui::shell_feed::snapshot();
        shell::shell_redraw_cover(&mut buf[..len], &state.scratch, &between, &snapshot, &cover);
        return Some(cover);
    }
    drop(guard);
    let snapshot = crate::ui::shell_feed::snapshot();
    render_product_shell_base(&mut buf[..len], &between);
    shell::render_shell_values(&mut buf[..len], &between, &snapshot);
    if let Some(rect) = between.term {
        crate::ui::terminal::restore_shell_grid(buf, w, rect);
    }
    Some(cover)
}

fn shell_boot_frame(now_ms: u64) -> shell::ShellBootFrameV1 {
    shell::ShellBootFrameV1 {
        now_ms,
        startup: crate::ui::shell_feed::startup(),
    }
}

/// True while the boot scene or its reveal owns Dawn's surface.
pub fn shell_boot_active() -> bool {
    matches!(
        SHELL_SURFACE.lock().boot,
        ShellBoot::Scene { .. } | ShellBoot::Assemble { .. }
    )
}

/// Advances the boot scene by one frame on Dawn (window #6) and returns the
/// surface-relative damage. The scene ends when the last boot step has been
/// reached, on any input, or at its time limit; the desktop is then built
/// off-screen and the horizon opens into it.
pub fn shell_boot_tick(win: &mut Window) -> Option<DawnDirtySetV1> {
    if win.id != 6 || win.surf_w <= 0 || win.surf_h <= 0 {
        return None;
    }
    let (w, h) = (win.surf_w as usize, win.surf_h as usize);
    let buf = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h)?;
    let len = w * h;
    if buf.len() < len {
        return None;
    }
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let (started_ms, assembling) = match state.boot {
        ShellBoot::Scene { started_ms } => (started_ms, false),
        ShellBoot::Assemble { started_ms } => (started_ms, true),
        ShellBoot::Pending | ShellBoot::Done => return None,
    };
    let since_start = now_ms.saturating_sub(started_ms);
    // What ends it is what a person does on purpose: a key press or the
    // pointer. A key being released, an input device announcing itself and
    // the first look at where the pointer stands are not that; they all
    // happen during every boot. Shown again, only a key ends it: the
    // pointer may be what asked for it.
    let replay = state.replay;
    if !assembling {
        let input = !win.visible
            || match replay {
                Some(_) => crate::ui::runtime::key_input_since(started_ms),
                None => crate::ui::runtime::deliberate_input_since(started_ms),
            };
        let frame = shell_boot_frame(match replay {
            Some(replay) => now_ms.saturating_sub(replay.clock0_ms),
            None => now_ms,
        });
        // The table stays a moment after its last step. A boot shown again
        // that never reached "ready" ends after the last step it did reach.
        let last_step = frame.startup.ready_ms().or_else(|| {
            replay.and(
                frame
                    .startup
                    .at_ms
                    .iter()
                    .copied()
                    .max()
                    .filter(|at| *at != 0),
            )
        });
        let ready =
            last_step.is_some_and(|at| frame.now_ms >= at.saturating_add(SHELL_BOOT_READY_HOLD_MS));
        // Once the final step is known, use the table's existing display hold
        // to upload the immutables and present the actual time-zero material.
        // Building the first shell base below activates the desktop texture.
        // The negotiated renderer is already known before it has a ready owner.
        let native = crate::ui::compositor::dawn_renderer_selection().backend == 3;
        let preload = native && last_step.is_some_and(|at| frame.now_ms >= at);
        if !(preload || ready || input || since_start >= SHELL_BOOT_MAX_MS) {
            // The first boot table is already visible. Start the device's
            // readback qualification while startup services are reporting,
            // and reuse this exact off-screen base at the table handoff.
            if native
                && replay.is_none()
                && state.boot_base.is_none()
                && let Some(backdrop) = crate::drivers::virtio_gpu::dawn_backdrop()
                && let Some(layout) = dawn_shell_layout(w, h)
                && let Some(pixels) = shell_base_pixels(&layout, len)
            {
                state.boot_base = Some(BootBase {
                    generation: backdrop.generation,
                    started_ms: now_ms,
                    layout,
                    pixels,
                });
            }
            let full = state
                .replay
                .as_mut()
                .is_some_and(|replay| core::mem::take(&mut replay.full_pending));
            shell::render_shell_boot_frame(buf, w, h, &frame, full);
            if full {
                return Some(DawnDirtySetV1::full(w, h));
            }
            let band = shell::shell_boot_band(w, h);
            return Some(dirty_set(&[band], (band.w * band.h).max(0) as usize));
        }
        // The scene is over. The table becomes the desktop: the desktop is
        // built off-screen without the dots that carry its quantities, and
        // each of those dots then flies in from a bar of the table. An
        // input asked for the desktop at once, and so does motion off.
        // The dots stand as they will when the desktop is complete. (Set by
        // assignment and outside the closure: the pinned compiler fails on
        // struct update syntax for this type inside one.)
        let mut settled = crate::ui::shell_feed::snapshot();
        settled.anim_ms = now_ms + shell::SHELL_BOOT_ASSEMBLE_MS;
        let motion = shell::shell_config().motion;
        let cached = state.boot_base.take();
        let mut prepare_start = now_ms.max(1);
        // The table becomes the desktop dot by dot in the shell's pixels,
        // at scale one only: a display with a scale shows the desktop at once.
        let built = (!input && motion && fb::UI_SCALE.is_one())
            .then(|| dawn_shell_layout(w, h))
            .flatten()
            .and_then(|layout| {
                let base = match cached {
                    Some(base)
                        if base.layout == layout
                            && base.pixels.len() == len
                            && crate::drivers::virtio_gpu::dawn_backdrop()
                                .is_some_and(|t| t.generation == base.generation) =>
                    {
                        prepare_start = base.started_ms.max(1);
                        base.pixels
                    }
                    _ => shell_base_pixels(&layout, len)?,
                };
                let mut desktop = alloc::vec::Vec::new();
                desktop.try_reserve_exact(len).ok()?;
                desktop.extend_from_slice(&base);
                let dots = shell::render_shell_values_without_dots(&mut desktop, &layout, &settled);
                if let Some(rect) = layout.term {
                    crate::ui::terminal::restore_shell_grid(&mut desktop, w, rect);
                }
                Some((layout, base, desktop, dots))
            });
        let Some((layout, base, desktop, dots)) = built else {
            // No motion, an input, no layout or no memory: the ordinary
            // render shows the desktop.
            note_boot(
                replay.is_some(),
                ShellBootReport {
                    outcome: if input {
                        ShellBootOutcome::AtOnceInput
                    } else if !motion {
                        ShellBootOutcome::AtOnceMotionOff
                    } else {
                        ShellBootOutcome::AtOnceUnbuilt
                    },
                    scene_ms: since_start,
                    frames: 0,
                    ms: 0,
                    input: match crate::ui::runtime::input_kind_since(started_ms) {
                        Some(kind) if input => kind.name(),
                        _ if input => "hidden",
                        _ => "",
                    },
                },
            );
            state.boot_base = None;
            state.boot = ShellBoot::Done;
            state.assembly = None;
            state.replay = None;
            drop(guard);
            crate::ui::terminal::surface_hold(false);
            return render_dawn_surface(buf, w, h, 0, true).then(|| DawnDirtySetV1::full(w, h));
        };
        state.shown = Some(layout);
        state.base = base;
        state.scratch_snapshot = None;
        state.motion = None;
        state.assembly = Some(ShellAssembly {
            preparation: native.then(|| BootPreparation {
                start_ms: prepare_start,
                table_handoff_ms: now_ms,
                not_before_ms: now_ms.saturating_add(last_step.map_or(0, |at| {
                    at.saturating_add(SHELL_BOOT_READY_HOLD_MS)
                        .saturating_sub(frame.now_ms)
                })),
                submitted: false,
            }),
            table: None,
            warming: crate::drivers::virtio_gpu::dawn_desktop_warming(),
            particles: ShellGpuParticles {
                started_ms: if native { prepare_start } else { 0 },
                scene: None,
                attempted: false,
                preparing: false,
            },
            timing: AnimationTiming::begin(if replay.is_some() {
                AnimationKind::Replay
            } else {
                AnimationKind::Boot
            }),
            frame,
            desktop,
            dots,
            scene_ms: since_start,
            frames: 0,
        });
        state.boot = ShellBoot::Assemble { started_ms: now_ms };
    }
    // Keep the live boot table on screen while the diagnostic renderer finishes
    // its first three readbacks. Start the flight clock with the first drawable
    // frame; keep all preparation time in the table's reported duration.
    if let ShellBoot::Assemble { started_ms } = state.boot
        && let Some(assembly) = state.assembly.as_mut()
        && assembly.warming
    {
        let input = !win.visible || crate::ui::runtime::deliberate_input_since(started_ms);
        let preparation = now_ms.saturating_sub(started_ms);
        if !input && preparation < 3000 && crate::drivers::virtio_gpu::dawn_desktop_warming() {
            shell::render_shell_boot_frame(buf, w, h, &assembly.frame, assembly.frames == 0);
            return Some(DawnDirtySetV1::full(w, h));
        }
        assembly.warming = false;
        if !input {
            if assembly.preparation.is_none() {
                assembly.scene_ms = assembly.scene_ms.saturating_add(preparation);
            }
            assembly.timing = AnimationTiming::begin(if replay.is_some() {
                AnimationKind::Replay
            } else {
                AnimationKind::Boot
            });
            state.boot = ShellBoot::Assemble { started_ms: now_ms };
        }
    }
    if let Some(assembly) = state.assembly.as_mut()
        && let Some(prep) = assembly.preparation.as_ref()
    {
        let interrupted = !win.visible
            || match replay {
                Some(_) => crate::ui::runtime::key_input_since(prep.start_ms),
                None => crate::ui::runtime::deliberate_input_since(prep.start_ms),
            };
        if !interrupted
            && crate::drivers::virtio_gpu::dawn_grains_available()
            && crate::drivers::virtio_gpu::dawn_boot_available(
                w,
                shell::shell_boot_band(w, h).h as usize,
            )
        {
            if prep.submitted {
                if !crate::drivers::virtio_gpu::dawn_preparation_completed(prep.start_ms)
                    || now_ms < prep.not_before_ms
                {
                    // The caller treats None as cancellation. Keep the effect
                    // alive without invalidating any pixels during the hold.
                    return Some(DawnDirtySetV1::default());
                }
                // This is an actual fence for this effect's visible time-zero
                // frame. Count setup in the table and its separate GPU record.
                assembly.scene_ms = assembly
                    .scene_ms
                    .saturating_add(now_ms.saturating_sub(prep.table_handoff_ms));
                assembly.timing = AnimationTiming::begin(if replay.is_some() {
                    AnimationKind::Replay
                } else {
                    AnimationKind::Boot
                });
                assembly.particles.preparing = false;
                assembly.preparation = None;
                state.boot = ShellBoot::Assemble { started_ms: now_ms };
            } else {
                assembly.particles.preparing = true;
            }
        } else {
            assembly.particles.preparing = false;
            assembly.preparation = None;
        }
    }
    let started_ms = match state.boot {
        ShellBoot::Assemble { started_ms } => started_ms,
        _ => now_ms,
    };
    let priming = state
        .assembly
        .as_ref()
        .is_some_and(|a| a.particles.preparing);
    let elapsed = if priming {
        0
    } else {
        now_ms.saturating_sub(started_ms)
    };
    // Input ends it at once: nobody should wait for an animation.
    let whole = elapsed >= shell::SHELL_BOOT_ASSEMBLE_MS;
    let done = !win.visible
        || whole
        || match replay {
            Some(_) => crate::ui::runtime::key_input_since(started_ms),
            None => crate::ui::runtime::deliberate_input_since(started_ms),
        };
    if !done
        && let (Some(layout), Some(assembly)) = (state.shown, state.assembly.as_mut())
        && layout.w as usize == w
        && layout.h as usize == h
    {
        if !priming {
            assembly.frames = assembly.frames.saturating_add(1);
        }
        let start = crate::ui::runtime::rdtsc();
        let client = win.client_rect();
        let gpu = assembly.particles.publish(
            elapsed as f32 / 1000.,
            [client.x, client.y, w as i32, h as i32],
            || shell::boot_grain_scene(&layout, &assembly.frame, &assembly.dots),
        );
        let band = shell::shell_boot_band(w, h);
        if gpu
            && layout.panels.iter().flatten().count() <= 5
            && crate::drivers::virtio_gpu::dawn_boot_available(w, band.h as usize)
        {
            let first = assembly.table.is_none();
            if first {
                assembly.table = shell::boot_table_image(buf, w, h, &assembly.frame);
            }
            if let Some(table) = assembly.table.as_ref() {
                if first {
                    buf[..len].copy_from_slice(&assembly.desktop);
                }
                crate::drivers::virtio_gpu::publish_boot_image(
                    crate::drivers::virtio_gpu::DawnBootImage {
                        texture_width: w,
                        pixels: table.clone(),
                        shell: [client.x, client.y, w as i32, h as i32],
                        band_y: band.y,
                        band_height: band.h,
                        uniforms: shell::boot_material(&layout, elapsed as f32 / 1000.),
                    },
                );
                if priming && let Some(prep) = assembly.preparation.as_mut() {
                    prep.submitted = true;
                    return Some(DawnDirtySetV1::full(w, h));
                }
                assembly
                    .timing
                    .painted(start, start, shell::GrainTiming::default());
                return Some(if first {
                    DawnDirtySetV1::full(w, h)
                } else {
                    // The framebuffer compositor already restores this pointer tile on
                    // every repaint. Only the GPU material changed in the rest of the shell.
                    let (cx, cy) = fb::cursor_xy_px();
                    let x = (cx as i32 - client.x).clamp(0, w as i32 - 1);
                    let y = (cy as i32 - client.y).clamp(0, h as i32 - 1);
                    dirty_set(&[ShellRect { x, y, w: 1, h: 1 }], 0)
                });
            }
        }
        // Unsupported material or allocation failure retains the CPU scene.
        assembly.preparation = None;
        assembly.particles.preparing = false;
        let grain = shell::render_shell_boot_assembly_timed(
            &mut buf[..len],
            &layout,
            &assembly.frame,
            elapsed,
            &assembly.desktop,
            if gpu { &[] } else { &assembly.dots },
            crate::ui::runtime::rdtsc,
        );
        assembly.timing.painted(start, start, grain);
        return Some(DawnDirtySetV1::full(w, h));
    }
    if let Some(assembly) = state.assembly.as_ref() {
        assembly.timing.finish(whole);
        note_boot(
            replay.is_some(),
            ShellBootReport {
                outcome: if whole {
                    ShellBootOutcome::Assembled
                } else {
                    ShellBootOutcome::Cut
                },
                scene_ms: assembly.scene_ms,
                frames: assembly.frames,
                ms: elapsed.min(shell::SHELL_BOOT_ASSEMBLE_MS),
                input: match crate::ui::runtime::input_kind_since(started_ms) {
                    _ if whole => "",
                    Some(kind) => kind.name(),
                    None => "hidden",
                },
            },
        );
    }
    state.boot_base = None;
    state.boot = ShellBoot::Done;
    state.assembly = None;
    state.replay = None;
    drop(guard);
    crate::ui::shell_feed::set_shell_active(true);
    crate::ui::terminal::surface_hold(false);
    render_dawn_surface(buf, w, h, 0, false).then(|| DawnDirtySetV1::full(w, h))
}

/// Shows the boot again on Dawn: the table from the measured step times,
/// then the table becoming the desktop. Returns false, and changes nothing,
/// unless the desktop is up with the terminal in its work area, nothing
/// else is moving on it, motion is on and the boot reached at least one
/// step. A key ends it at once.
pub fn shell_boot_replay() -> bool {
    let ui = shell::shell_ui();
    if !shell::shell_config().motion || ui.palette.is_some() || ui.view != ui.stage() {
        return false;
    }
    let startup = crate::ui::shell_feed::startup();
    let Some(first) = startup.at_ms.iter().copied().filter(|at| *at != 0).min() else {
        return false;
    };
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut state = SHELL_SURFACE.lock();
    if state.boot != ShellBoot::Done
        || state.slide.is_some()
        || state.fx.is_some()
        || state.shown.is_none()
    {
        return false;
    }
    state.boot = ShellBoot::Scene { started_ms: now_ms };
    state.replay = Some(ShellReplay {
        // The table starts a little before its first step is reached.
        clock0_ms: now_ms.saturating_sub(first.saturating_sub(400)),
        full_pending: true,
    });
    state.motion = None;
    state.scratch_snapshot = None;
    state.retained_city = None;
    drop(state);
    crate::ui::terminal::surface_hold(true);
    true
}

fn dirty_set(rects: &[ShellRect], dirty_px: usize) -> DawnDirtySetV1 {
    let mut set = DawnDirtySetV1 {
        dirty_px,
        ..DawnDirtySetV1::default()
    };
    if rects.len() <= DAWN_DIRTY_MAX_RECTS {
        for (slot, r) in set.rects.iter_mut().zip(rects) {
            *slot = DawnDirtyRectV1 {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            };
        }
        set.count = rects.len();
    } else {
        // More regions than damage slots: one box that covers them all.
        let x0 = rects.iter().map(|r| r.x).min().unwrap_or(0);
        let y0 = rects.iter().map(|r| r.y).min().unwrap_or(0);
        let x1 = rects.iter().map(|r| r.right()).max().unwrap_or(0);
        let y1 = rects.iter().map(|r| r.bottom()).max().unwrap_or(0);
        set.rects[0] = DawnDirtyRectV1 {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        };
        set.count = 1;
    }
    set
}

/// Redraws the live shell values on Dawn (window #6) without touching the
/// terminal. The new frame is rendered off-screen and only the changed part
/// of each redrawn region is copied back; the returned rectangles are
/// surface-relative damage. Returns `(dirty set, surface pixel count)`.
pub fn refresh_shell_surface(win: &mut Window) -> Option<(DawnDirtySetV1, usize)> {
    if win.id != 6 || win.surf_w <= 0 || win.surf_h <= 0 {
        return None;
    }
    let (w, h) = (win.surf_w as usize, win.surf_h as usize);
    note_shell_pixels(win);
    let buf = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h)?;
    let len = w * h;
    let full = |buf: &mut [u32]| {
        render_dawn_surface(buf, w, h, 0, false).then(|| (DawnDirtySetV1::full(w, h), len))
    };
    let Some(layout) = dawn_shell_layout(w, h) else {
        return full(buf);
    };
    let mut guard = SHELL_SURFACE.lock();
    if guard.boot != ShellBoot::Done || guard.slide.is_some() || guard.fx.is_some() {
        return None;
    }
    if guard.backdrop_changed || guard.shown != Some(layout) || buf.len() < len {
        // The surface shows another layout: a full render sorts it out.
        drop(guard);
        return full(buf);
    }
    let state = &mut *guard;
    if state.base.len() != len {
        state.base = shell_base_pixels(&layout, len)?;
        state.scratch_snapshot = None;
    }
    if state.scratch.len() != len {
        state.scratch_snapshot = None;
        state.scratch = alloc::vec::Vec::new();
        state.scratch.try_reserve_exact(len).ok()?;
        state.scratch.resize(len, 0);
    }
    let snapshot = crate::ui::shell_feed::snapshot();
    if state.retain_city(&layout, &snapshot) {
        return Some((ink_damage(), len));
    }
    state.retained_city = None;
    // Only regions whose inputs changed are restored from the base layer and
    // redrawn; the rest of the scratch frame already shows current values.
    let mut changed = match state.scratch_snapshot.as_ref() {
        Some(prev) => shell::shell_region_changes(&layout, prev, &snapshot),
        None => {
            state.scratch.copy_from_slice(&state.base);
            [true; SHELL_REGION_COUNT]
        }
    };
    // A motion still running is replaced: its regions are redrawn too, so
    // they do not stay at an in-between frame.
    let interrupted = state.motion.take();
    if let Some(motion) = interrupted.as_ref() {
        motion.timing.finish(false);
        count_motion(3);
        for (flag, moving) in changed.iter_mut().zip(motion.regions) {
            *flag |= moving;
        }
    }
    // Values that changed move to their new state over the next frames; the
    // first frame of that motion is the old state, drawn here. What the
    // pointer touches is not a value on its way: it shows at once.
    shell::shell_visible_refresh_regions(&layout, &snapshot.ui, &mut changed);
    let valued = match state.scratch_snapshot.as_ref() {
        Some(prev) => shell::shell_region_changes(
            &layout,
            prev,
            // Neither what the pointer touches nor the motion clock is a
            // value on its way.
            &ShellSnapshotV1 {
                ui: prev.ui,
                anim_ms: prev.anim_ms,
                ..snapshot
            },
        ),
        None => [true; SHELL_REGION_COUNT],
    };
    // A panel that has no place moves nothing: no frames are drawn for it.
    let moving: [bool; SHELL_REGION_COUNT] = core::array::from_fn(|region| {
        changed[region]
            && valued[region]
            && shell::shell_region_animates(region)
            && !shell::shell_region_rect(&layout, region).is_empty()
    });
    let mut motion = match state.scratch_snapshot {
        Some(prev)
            if interrupted.is_none()
                && shell::shell_config().motion
                && moving.iter().any(|m| *m) =>
        {
            count_motion(0);
            Some(ShellMotion {
                timing: AnimationTiming::begin(AnimationKind::Values),
                prev,
                next: snapshot,
                started_ms: crate::orchestrator::monotonic_ms(),
                regions: moving,
                frames: 0,
            })
        }
        _ => None,
    };
    let start = crate::ui::runtime::rdtsc();
    let _ = shell::shell_redraw_regions_in_motion(
        &mut state.scratch,
        &state.base,
        &layout,
        motion.as_ref().map(|m| &m.prev),
        &snapshot,
        &changed,
        if motion.is_some() { 0 } else { 1000 },
    );
    let parts = parts_cells(state, &layout, &snapshot, &changed);
    state.scratch_snapshot = Some(snapshot);
    let (rects, count, dirty_px) =
        shell::shell_commit_regions(&mut buf[..len], &state.scratch, &layout, &changed);
    if let Some(motion) = &mut motion {
        motion.timing.painted(start, start, Default::default());
    }
    state.motion = motion;
    Some((
        with_parts_cells(
            &mut buf[..len],
            state,
            &layout,
            &rects[..count],
            dirty_px,
            &parts,
        ),
        len,
    ))
}

/// The cells of the parts view that moved between the frame the scratch
/// shows and `snapshot`, drawn again into the scratch frame: only when the
/// view's region is not drawn again whole anyway (`changed`).
fn parts_cells(
    state: &mut ShellSurfaceState,
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    changed: &[bool; SHELL_REGION_COUNT],
) -> alloc::vec::Vec<shell::ShellRect> {
    match state.scratch_snapshot.as_ref() {
        Some(prev)
            if layout.view == shell::ShellViewV1::Parts && !changed[shell::SHELL_REGION_VIEW] =>
        {
            shell::shell_redraw_parts(&mut state.scratch, layout, prev, snapshot)
        }
        _ => alloc::vec::Vec::new(),
    }
}

/// What drawing the parts view cell by cell has cost since boot: frames
/// drawn so, the counter ticks of all of them and of the slowest, and the
/// pixels copied to the surface. A development diagnostic (`shell fps`).
static PARTS_FRAMES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PARTS_TICKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PARTS_MAX_TICKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PARTS_PIXELS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The parts view's frames drawn cell by cell since boot: how many, the
/// microseconds of drawing and copying them on average and at most, and the
/// pixels a frame copied on average.
pub fn shell_parts_draw_costs() -> (u64, u64, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    let frames = PARTS_FRAMES.load(Relaxed);
    let hz = crate::drivers::framebuffer::hud_tsc_hz().max(1);
    let us = |ticks: u64| (u128::from(ticks) * 1_000_000 / u128::from(hz)) as u64;
    if frames == 0 {
        return (0, 0, 0, 0);
    }
    (
        frames,
        us(PARTS_TICKS.load(Relaxed)) / frames,
        us(PARTS_MAX_TICKS.load(Relaxed)),
        PARTS_PIXELS.load(Relaxed) / frames,
    )
}

fn count_parts_frame(start: u64, pixels: usize) {
    use core::sync::atomic::Ordering::Relaxed;
    let ticks = crate::ui::runtime::rdtsc().saturating_sub(start);
    PARTS_FRAMES.fetch_add(1, Relaxed);
    PARTS_TICKS.fetch_add(ticks, Relaxed);
    PARTS_MAX_TICKS.fetch_max(ticks, Relaxed);
    PARTS_PIXELS.fetch_add(pixels as u64, Relaxed);
}

/// The damage of a refresh: its regions and the parts view's cells, which
/// are copied from the scratch frame to the surface here.
fn with_parts_cells(
    buf: &mut [u32],
    state: &ShellSurfaceState,
    layout: &ShellLayoutV1,
    regions: &[shell::ShellRect],
    dirty_px: usize,
    cells: &[shell::ShellRect],
) -> DawnDirtySetV1 {
    if cells.is_empty() {
        return dirty_set(regions, dirty_px);
    }
    let (copied, cell_px) = shell::shell_commit_rects(buf, &state.scratch, layout, cells);
    let mut all = alloc::vec::Vec::with_capacity(regions.len() + copied.len());
    all.extend_from_slice(regions);
    all.extend_from_slice(&copied);
    dirty_set(&all, dirty_px + cell_px)
}

/// Redraws on Dawn (window #6) what moves by itself: the values are those
/// the surface already shows, and only the motion clock and what the
/// pointer touches are read anew. A sample that arrived meanwhile is left
/// to the refresh that follows it, so this never starts a motion of values.
/// Nothing is drawn, and `None` returned, unless the surface shows a
/// settled shell: no boot scene, move, window effect or motion of values,
/// and its cached layers in place.
pub fn refresh_shell_ambient(win: &mut Window) -> Option<DawnDirtySetV1> {
    if win.id != 6 || win.surf_w <= 0 || win.surf_h <= 0 {
        return None;
    }
    let (w, h) = (win.surf_w as usize, win.surf_h as usize);
    let buf = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h)?;
    let len = w * h;
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let layout = state.shown?;
    if state.boot != ShellBoot::Done
        || state.slide.is_some()
        || state.fx.is_some()
        || state.motion.is_some()
        || state.backdrop_changed
        || layout.w as usize != w
        || layout.h as usize != h
        || buf.len() < len
        || state.base.len() != len
        || state.scratch.len() != len
    {
        return None;
    }
    let prev = *state.frame()?;
    let mut snapshot = prev;
    snapshot.anim_ms = crate::orchestrator::monotonic_ms().max(1);
    snapshot.ui = shell::shell_ui();
    if state.retain_city(&layout, &snapshot) {
        return Some(ink_damage());
    }
    let mut changed = if state.retained_city.take().is_some() {
        state.scratch.copy_from_slice(&state.base);
        [true; SHELL_REGION_COUNT]
    } else {
        shell::shell_region_changes(&layout, &prev, &snapshot)
    };
    shell::shell_visible_refresh_regions(&layout, &snapshot.ui, &mut changed);
    let _ = shell::shell_redraw_regions_in_motion(
        &mut state.scratch,
        &state.base,
        &layout,
        None,
        &snapshot,
        &changed,
        1000,
    );
    let parts_start = crate::ui::runtime::rdtsc();
    let parts = parts_cells(state, &layout, &snapshot, &changed);
    state.scratch_snapshot = Some(snapshot);
    let (rects, count, dirty_px) =
        shell::shell_commit_regions(&mut buf[..len], &state.scratch, &layout, &changed);
    let dirty = with_parts_cells(
        &mut buf[..len],
        state,
        &layout,
        &rects[..count],
        dirty_px,
        &parts,
    );
    if !parts.is_empty() {
        count_parts_frame(parts_start, dirty.dirty_px.saturating_sub(dirty_px));
    }
    Some(dirty)
}

/// True while changed values are still moving to their new state.
pub fn shell_in_motion() -> bool {
    SHELL_SURFACE.lock().motion.is_some()
}

/// Ink submits the whole draw list. A single damaged pixel schedules the
/// compositor without transferring a second software copy of the scene.
const INK_DAMAGE: ShellRect = ShellRect {
    x: 0,
    y: 0,
    w: 1,
    h: 1,
};
fn ink_damage() -> DawnDirtySetV1 {
    dirty_set(&[INK_DAMAGE], 1)
}

/// Draws the next frame of the running motion on Dawn (window #6); `finish`
/// jumps to its end. Returns the surface-relative damage.
pub fn shell_motion_tick(win: &mut Window, finish: bool) -> Option<DawnDirtySetV1> {
    if win.id != 6 || win.surf_w <= 0 || win.surf_h <= 0 {
        return None;
    }
    let (w, h) = (win.surf_w as usize, win.surf_h as usize);
    let buf = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h)?;
    let len = w * h;
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let layout = state.shown?;
    let valid = buf.len() >= len && state.base.len() == len && state.scratch.len() == len;
    let Some(motion) = state.motion.as_mut().filter(|_| valid) else {
        state.motion = None;
        return None;
    };
    let now_ms = crate::orchestrator::monotonic_ms();
    let elapsed = now_ms.saturating_sub(motion.started_ms);
    motion.frames = motion.frames.saturating_add(1);
    let permille = if finish || elapsed >= shell::SHELL_MOTION_MS {
        1000
    } else {
        (elapsed * 1000 / shell::SHELL_MOTION_MS) as u32
    };
    // What moves by itself keeps moving while values are on their way: the
    // motion clock goes on, and the regions that follow it are drawn too.
    let mut regions = motion.regions;
    if motion.next.anim_ms != 0 {
        let mut stirred = motion.next;
        stirred.anim_ms = now_ms.max(1);
        let follows = shell::shell_region_changes(&layout, &motion.next, &stirred);
        for (flag, moved) in regions.iter_mut().zip(follows) {
            *flag |= moved;
        }
        motion.next = stirred;
    }
    let shown = motion.next;
    let start = crate::ui::runtime::rdtsc();
    if permille < 1000
        && crate::drivers::virtio_gpu::dawn_ink_active()
        && crate::drivers::virtio_gpu::dawn_grains_available()
    {
        motion.timing.painted(start, start, Default::default());
        return Some(ink_damage());
    }
    let _ = shell::shell_redraw_regions_in_motion(
        &mut state.scratch,
        &state.base,
        &layout,
        Some(&motion.prev),
        &motion.next,
        &regions,
        permille,
    );
    let (rects, count, dirty_px) =
        shell::shell_commit_regions(&mut buf[..len], &state.scratch, &layout, &regions);
    // The settled frame is presented after the measured animation interval.
    if permille >= 1000 {
        motion.timing.finish(elapsed >= shell::SHELL_MOTION_MS);
        if elapsed >= shell::SHELL_MOTION_MS {
            // The frame at the start was drawn by the refresh that began
            // the motion, so the frames counted here span all of `elapsed`.
            // Only a motion that ran its whole time is a measure of pace.
            crate::ui::shell_feed::note_pace(false, motion.frames + 1, elapsed);
            count_motion(1);
        } else {
            count_motion(2);
        }
        state.motion = None;
        // The frame just drawn is the snapshot at the clock of this frame.
        state.scratch_snapshot = Some(shown);
    } else {
        motion.timing.painted(start, start, Default::default());
    }
    Some(dirty_set(&rects[..count], dirty_px))
}

/// How soon the shell should be drawn again although nothing was sampled:
/// every frame while a notice arrives or a wave runs, about six times a
/// second while dots breathe, `None` when nothing moves by itself (motion off, the
/// boot scene, a move of the layout, or nothing drawn yet).
pub fn shell_ambient_interval_ms(now_ms: u64) -> Option<u64> {
    let state = SHELL_SURFACE.lock();
    if state.boot != ShellBoot::Done || state.slide.is_some() || state.fx.is_some() {
        return None;
    }
    let shown = state.frame()?;
    if shown.anim_ms == 0 || !shell::shell_config().motion {
        return None;
    }
    let arriving = shown
        .notices
        .newest()
        .is_some_and(|n| now_ms.saturating_sub(n.at_ms) < shell::SHELL_NOTICE_ARRIVE_MS + 200);
    let ui = shell::shell_ui();
    let wave = ui.ripple.is_some_and(|press| press.runs(now_ms));
    let grip = shell::shell_grip_moving(&ui, now_ms);
    // A point of a seat lights up, or what waits comes up.
    let seats = shell::shell_mac_stirs(&shown.mac, now_ms);
    // A sample of the parts view plays.
    let parts = state.shown.is_some_and(|layout| {
        let mut now = *shown;
        now.anim_ms = now_ms.max(1);
        now.ui = ui;
        shell::shell_parts_moving(&layout, &now)
    });
    let flight = ui.view == shell::ShellViewV1::City
        && ui.palette.is_none()
        && (ui.spatial.moving(now_ms) || ui.spatial.moving(shown.anim_ms));
    // What was chosen in the updates view comes onto its stage, and the
    // pieces of the settings go over to what was chosen there.
    let chosen = {
        let mut now = *shown;
        now.anim_ms = now_ms.max(1);
        now.ui = ui;
        shell::shell_updates_moving(&now)
            || shell::shell_settings_moving(&now)
            || shell::shell_system_moving(&now)
    };
    Some(
        if arriving || wave || grip || seats || parts || flight || chosen {
            16
        } else if matches!(
            ui.view,
            shell::ShellViewV1::Updates | shell::ShellViewV1::City
        ) && shell::shell_updates_stir(shown)
        {
            33
        } else {
            160
        },
    )
}

/// True while a window is arriving or leaving on the shell's surface.
pub fn shell_fx_active() -> bool {
    SHELL_SURFACE.lock().fx.is_some()
}

/// Starts the arrival (`enter`) or the leaving of window `id`, which is or
/// was at screen rectangle `rect`. Nothing starts, and None is returned,
/// while the shell is not what Dawn shows, moves its layout, has its
/// palette open or already draws such an effect, or without memory to
/// keep what lies under it. With motion off the window only fades in or
/// out. An arriving window is veiled until the effect ends.
/// Borrow the current shell under WINS. The surface pool can have moved
/// since its last refresh. Return the screen area to compose before the FX.
pub fn shell_fx_begin(
    win: &Window,
    enter: bool,
    id: u16,
    rect: Rect,
    title: &'static str,
    chrome: bool,
) -> Option<Rect> {
    if win.id != 6 || id == 6 || shell::shell_ui().palette.is_some() {
        return None;
    }
    let (sw, sh) = (win.surf_w, win.surf_h);
    let client = win.client_rect();
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let layout = state.shown?;
    // The arrival is drawn grain by grain in the shell's pixels, which it
    // does at scale one only: on a display with a scale the window is shown
    // at once.
    if state.boot != ShellBoot::Done
        || state.slide.is_some()
        || state.fx.is_some()
        || layout.w != sw
        || layout.h != sh
        || layout.units.is_some()
    {
        return None;
    }
    let buf = surf_slice_mut(win.surf_off, sw, sh)?;
    // The window was asked for at its tab in the top bar, else at the
    // terminal's caret when the terminal is what the work area shows.
    let caret = layout.term.map(|term| {
        let (cx, cy) = crate::ui::terminal::surface_caret_px();
        (term.x + cx.min(term.w), term.y + cy.min(term.h))
    });
    // From the sign it was started from, where there is a dock, and back
    // into it.
    let origin = crate::ui::shell_dock::origin_of(id)
        .unwrap_or_else(|| shell::shell_fx_origin(&layout, state.frame(), id, caret));
    let look = window_chrome();
    let fx = shell::ShellFxV1 {
        kind: if enter {
            shell::ShellFxKindV1::Enter
        } else {
            shell::ShellFxKindV1::Leave
        },
        window: id,
        rect: ShellRect {
            x: rect.x - client.x,
            y: rect.y - client.y,
            w: rect.w,
            h: rect.h,
        },
        origin,
        title,
        look: shell::ShellFxLookV1 {
            title_h: if chrome { look.title_h } else { 0 },
            title_bg: look.title_bg[1],
            title_ink: look.title_ink[1],
            border: look.border[1],
            body: Some(plain_client_color()),
            buttons: chrome.then_some(shell::ShellChromeV1::MARK_STRENGTH[1]),
        },
        started_ms: now_ms,
        grains: shell::shell_config().motion,
    };
    let cover = shell::shell_fx_cover(&layout, &fx);
    if cover.is_empty() {
        return None;
    }
    let mut under = alloc::vec::Vec::new();
    under
        .try_reserve_exact(cover.w as usize * cover.h as usize)
        .ok()?;
    // The first software frame after a GPU-only flight must repaint the
    // whole current camera, including the pixels outside this window.
    let damage = if state.retained_city.is_some() {
        if !state.restore_city(buf, &layout) {
            return None;
        }
        client
    } else {
        rect
    };
    for y in cover.y..cover.bottom() {
        let row = y as usize * sw as usize;
        under.extend_from_slice(&buf[row + cover.x as usize..row + cover.right() as usize]);
    }
    state.fx = Some(ShellFxRun {
        timing: AnimationTiming::begin(if enter {
            AnimationKind::Enter
        } else {
            AnimationKind::Leave
        }),
        fx,
        cover,
        under,
        frames: 0,
    });
    count_fx(0);
    // Values on their way end where they are going: the effect owns its
    // part of the surface until it is over.
    state.motion = None;
    if enter {
        SHELL_FX_VEIL.store(id, core::sync::atomic::Ordering::Relaxed);
    }
    drop(guard);
    crate::ui::terminal::surface_hold(true);
    Some(damage)
}

/// Draws the next frame of the running window effect on Dawn (window #6);
/// `finish` ends it now. Returns the surface-relative rectangle that can
/// show other pixels than before and, when the effect ended, the window
/// that was veiled for it. `None` when no effect runs.
pub fn shell_fx_tick(win: &mut Window, finish: bool) -> Option<(ShellRect, bool, u16)> {
    let now_ms = crate::orchestrator::monotonic_ms();
    let buf = (win.id == 6 && win.surf_w > 0 && win.surf_h > 0)
        .then(|| surf_slice_mut(win.surf_off, win.surf_w, win.surf_h))
        .flatten();
    let mut guard = SHELL_SURFACE.lock();
    let state = &mut *guard;
    let run = state.fx.as_mut()?;
    let (w, h) = (win.surf_w.max(0) as usize, win.surf_h.max(0) as usize);
    let cover = run.cover;
    let window = run.fx.window;
    let fits = buf.as_ref().is_some_and(|buf| buf.len() >= w * h)
        && state
            .shown
            .is_some_and(|l| l.w as usize == w && l.h as usize == h)
        && cover.right() as usize <= w
        && cover.bottom() as usize <= h;
    let over = finish
        || !fits
        || run.fx.done(now_ms)
        || crate::ui::runtime::key_input_since(run.fx.started_ms + 40);
    if let (true, Some(buf)) = (fits, buf) {
        let start = crate::ui::runtime::rdtsc();
        // What lay under the effect comes back, then this frame of it.
        for (i, y) in (cover.y..cover.bottom()).enumerate() {
            let row = y as usize * w;
            let src = i * cover.w as usize;
            buf[row + cover.x as usize..row + cover.right() as usize]
                .copy_from_slice(&run.under[src..src + cover.w as usize]);
        }
        if !over && let Some(layout) = state.shown {
            let restored = crate::ui::runtime::rdtsc();
            // The grains are 2px squares on a grid: drawn on the shell's
            // own surface, they cost less than handing them to the GPU.
            let grain = shell::render_shell_fx_timed(
                &mut buf[..w * h],
                &layout,
                &run.fx,
                now_ms,
                crate::ui::runtime::rdtsc,
            );
            run.timing.painted(start, restored, grain);
            run.frames = run.frames.saturating_add(1);
        }
    }
    if !over {
        return Some((cover, false, window));
    }
    // Only an effect that ran its whole time is a measure of pace.
    let (frames, elapsed, whole) = (
        run.frames,
        now_ms.saturating_sub(run.fx.started_ms),
        run.fx.done(now_ms),
    );
    run.timing.finish(whole && fits && !finish);
    count_fx(if whole { 1 } else { 2 });
    state.fx = None;
    // The surface under the effect may be a moment old: the next refresh
    // compares every region.
    state.scratch_snapshot = None;
    drop(guard);
    SHELL_FX_VEIL.store(0, core::sync::atomic::Ordering::Relaxed);
    if whole {
        crate::ui::shell_feed::note_fx_pace(frames, elapsed);
    }
    shell_release_terminal();
    crate::ui::shell_feed::request_refresh();
    Some((cover, true, window))
}

pub(super) fn seed_surface(win: &mut Window) {
    seed_surface_with_phase(win, 0);
}

pub fn refresh_dynamic_surface(win: &mut Window) -> bool {
    if win.id != 6 {
        return false;
    }
    let phase = ((crate::orchestrator::monotonic_ms() / 120) & 0x03ff) as u16;
    if win.surf_w <= 0 || win.surf_h <= 0 {
        return false;
    }
    note_shell_pixels(win);
    let Some(buf) = surf_slice_mut(win.surf_off, win.surf_w, win.surf_h) else {
        return false;
    };
    render_dawn_surface(buf, win.surf_w as usize, win.surf_h as usize, phase, false)
}

/// Where the shell's own pixels are: its surface (offset, width, height) and
/// the screen position of its top left. Set whenever the shell is drawn or
/// refreshed.
static SHELL_PIXELS: crate::util::sync::Mutex<Option<(usize, i32, i32, i32, i32)>> =
    crate::util::sync::Mutex::new(None);

/// Records where Dawn's surface is, for what draws on it or reads from it
/// without the window at hand (rounded window corners, a window's arrival,
/// the place of a press).
fn note_shell_pixels(win: &Window) {
    let client = win.client_rect();
    *SHELL_PIXELS.lock() = Some((win.surf_off, win.surf_w, win.surf_h, client.x, client.y));
}

/// Largest corner radius a window is rounded with, in device pixels.
const CORNER_MAX: i32 = fb::UI_SCALE.px(24);

/// The radius of the corners of a window whose frame is `rect`, from the
/// shell's theme, in device pixels. Below 2 the corners are square.
pub fn window_corner_radius(rect: Rect) -> i32 {
    fb::UI_SCALE
        .px(i32::from(shell::shell_config().theme.radius))
        .min(CORNER_MAX)
        .min(rect.w / 2)
        .min(rect.h / 2)
}

/// The radius the corners of a window at `rect` are drawn with now: the
/// theme's while the shell is shown, 0 (square) otherwise or below 2.
fn frame_radius(rect: Rect) -> i32 {
    let shown = SHELL_SURFACE
        .try_lock()
        .is_some_and(|state| state.shown.is_some());
    let r = window_corner_radius(rect);
    if shown && r >= 2 { r } else { 0 }
}

/// The shadow under a framed window, as the window shader draws it on the
/// GPU (`dawn_window.frag.tgsi`, `reference_desktop_windows`): the frame's
/// rounded outline moved down by `SHADOW_DROP`, at most `SHADOW_STRENGTH`
/// black, fading with the square of `1 - SHADOW_FADE * distance`.
const SHADOW_DROP: f32 = 3.0;
const SHADOW_STRENGTH: f32 = 0.22;
const SHADOW_FADE: f32 = 0.18;

/// How far that shadow reaches past the frame: left, top, right, bottom.
/// It is gone where `1 - SHADOW_FADE * distance` reaches 0, 5.6 px out from
/// the outline moved down by 3 px.
pub const WINDOW_SHADOW_REACH: [i32; 4] = [6, 3, 6, 9];

/// Everything a framed window at `rect` draws: the frame and its shadow.
pub fn window_shadow_bounds(rect: Rect) -> Rect {
    let [left, top, right, bottom] = WINDOW_SHADOW_REACH;
    Rect {
        x: rect.x - left,
        y: rect.y - top,
        w: rect.w + left + right,
        h: rect.h + top + bottom,
    }
}

/// Signed distance from the pixel (lx, ly) of a `w` x `h` frame, counted
/// from its top left, to the frame's outline rounded with `r` and moved
/// down by `drop`: negative inside. The window shader's own measure.
fn frame_distance(lx: i32, ly: i32, w: f32, h: f32, r: f32, drop: f32) -> f32 {
    let dx = (lx as f32 + 0.5 - w * 0.5).abs() - (w * 0.5 - r);
    let dy = (ly as f32 + 0.5 - h * 0.5 - drop).abs() - (h * 0.5 - r);
    libm::sqrtf(dx.max(0.0) * dx.max(0.0) + dy.max(0.0) * dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

/// Darkens what lies under the shadow of the framed window at `rect`,
/// within `clip`, where the window itself does not cover it. Draw it over
/// what lies under the window, once per redraw of that, and before the
/// window: the shadow follows the rounded corners, and outside their arcs
/// it shows with what lies beneath.
fn draw_window_shadow(win: &Window, rect: Rect, clip: Rect) {
    if !win.visible || !win.has_server_chrome() || rect.w <= 2 || rect.h <= 2 {
        return;
    }
    let Some((fbw, fbh)) = fb::fb_size() else {
        return;
    };
    let screen = Rect {
        x: 0,
        y: 0,
        w: fbw as i32,
        h: reserved_start_y(fbh as i32),
    };
    let Some(area) = rect_intersect(window_shadow_bounds(rect), clip)
        .and_then(|area| rect_intersect(area, screen))
    else {
        return;
    };
    let r = frame_radius(rect);
    let (w, h, rf) = (rect.w as f32, rect.h as f32, r as f32);
    const RUN: usize = 64;
    let mut run = [0u32; RUN];
    for y in area.y..area.y + area.h {
        let ly = y - rect.y;
        // The part of the row the window wholly covers: no shadow there.
        let (cover_x0, cover_x1) = if ly >= r && ly < rect.h - r {
            (rect.x, rect.x + rect.w)
        } else if ly >= 0 && ly < rect.h {
            (rect.x + r, rect.x + rect.w - r)
        } else {
            (i32::MIN, i32::MIN)
        };
        let mut x = area.x;
        let right = area.x + area.w;
        while x < right {
            if x >= cover_x0 && x < cover_x1 {
                x = cover_x1;
                continue;
            }
            let stop = if x < cover_x0 {
                cover_x0.min(right)
            } else {
                right
            };
            let end = stop.min(x + RUN as i32);
            let mut any = false;
            for (slot, px) in run.iter_mut().zip(x..end) {
                let lx = px - rect.x;
                let face = (0.5 - frame_distance(lx, ly, w, h, rf, 0.0)).clamp(0.0, 1.0);
                let fade = (1.0 - SHADOW_FADE * frame_distance(lx, ly, w, h, rf, SHADOW_DROP))
                    .clamp(0.0, 1.0);
                let alpha = (SHADOW_STRENGTH * fade * fade * (1.0 - face) * 255.0 + 0.5) as u32;
                *slot = alpha.min(255) << 24;
                any |= alpha > 0;
            }
            if any {
                let n = (end - x) as usize;
                fb::blit_rgba8888(x, y, end - x, 1, &run[..n], n);
            }
            x = end;
        }
    }
}

/// The squares at the bottom of `rect` that its rounded corners are drawn
/// in. The frame's arc there crosses the client, so a redraw of the client
/// has to be followed by one of the frame. Empty when the corners are square.
pub fn window_bottom_corners(rect: Rect) -> [Rect; 2] {
    let r = window_corner_radius(rect);
    let r = if r < 2 { 0 } else { r };
    [rect.x, rect.x + rect.w - r].map(|x| Rect {
        x,
        y: rect.y + rect.h - r,
        w: r,
        h: r,
    })
}

/// The parts of the client of `win` shown at `rect` that neither its own
/// surface nor its client's buffer reaches, both laid from the client's top
/// left. Empty unless the window is shown larger than its pixels, as while
/// a resize is not committed yet. A SURF v2 window draws its own buffer and
/// has none.
pub fn window_uncovered_client(win: &Window, rect: Rect) -> [Rect; 4] {
    let empty = Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
    if crate::ui::surfv2::is_active_for(win.id) {
        return [empty; 4];
    }
    let client = win.client_rect_for(rect);
    let (ox, oy) = (client.x, client.y);
    let own = outside_of_corner_rect(client, ox, oy, win.surf_w.max(0), win.surf_h.max(0));
    let (ew, eh) = match win.ext {
        Some(ext) if !ext.is_null() => (ext.w.max(0), ext.h.max(0)),
        _ => (0, 0),
    };
    let [a, b] = own.map(|part| outside_of_corner_rect(part, ox, oy, ew, eh));
    [a[0], a[1], b[0], b[1]]
}

/// The squares the rounded corners of a window at `rect` are drawn in, as
/// they are drawn now (`frame_radius`): top left, top right, bottom left,
/// bottom right. Empty while the corners are square.
pub fn window_corner_squares(rect: Rect) -> [Rect; 4] {
    let r = frame_radius(rect);
    [
        (rect.x, rect.y),
        (rect.x + rect.w - r, rect.y),
        (rect.x, rect.y + rect.h - r),
        (rect.x + rect.w - r, rect.y + rect.h - r),
    ]
    .map(|(x, y)| Rect { x, y, w: r, h: r })
}

/// What the screen showed in the corner squares of a window before the
/// window was drawn there: what lies beneath its corners, shadow included.
struct Beneath {
    r: i32,
    /// The part of each square that was read; `r * r` pixels per square.
    read: [Option<Rect>; 4],
    pixels: alloc::vec::Vec<u32>,
}

impl Beneath {
    fn at(&self, corner: usize, x: i32, y: i32, square: Rect) -> Option<u32> {
        let part = self.read[corner]?;
        let inside = x >= part.x && y >= part.y && x < part.x + part.w && y < part.y + part.h;
        inside.then(|| {
            self.pixels[corner * (self.r * self.r) as usize
                + ((y - square.y) * self.r + x - square.x) as usize]
        })
    }
}

/// Reads what lies beneath the corners of the window at `rect` within
/// `clip`, before the window is drawn there. `None` while its corners are
/// square, or when the screen cannot be read; the corners then show the
/// shell's own pixels outside their arcs.
fn corners_beneath(win: &Window, rect: Rect, clip: Rect) -> Option<Beneath> {
    if win.id == 6 {
        return None;
    }
    let squares = window_corner_squares(rect);
    let r = squares[0].w;
    if r < 2 {
        return None;
    }
    let (fbw, fbh) = fb::fb_size()?;
    let screen = Rect {
        x: 0,
        y: 0,
        w: fbw as i32,
        h: fbh as i32,
    };
    let n = (r * r) as usize;
    let mut pixels = alloc::vec::Vec::new();
    pixels.try_reserve_exact(4 * n).ok()?;
    pixels.resize(4 * n, 0);
    let mut read = [None; 4];
    for (corner, square) in squares.into_iter().enumerate() {
        let Some(part) = rect_intersect(square, clip).and_then(|p| rect_intersect(p, screen))
        else {
            continue;
        };
        let at = corner * n + ((part.y - square.y) * r + part.x - square.x) as usize;
        if fb::read_rect_argb8888(
            part.x,
            part.y,
            part.w,
            part.h,
            &mut pixels[at..],
            r as usize,
        ) {
            read[corner] = Some(part);
        }
    }
    Some(Beneath { r, read, pixels })
}

/// Rounds the corners of a window that was just drawn at `rect`, while the
/// shell is shown: outside the arc what lay beneath the window shows again,
/// and `border`, when the window has one, follows the arc. The radius is
/// the theme's, the one the shell's cards have. Only pixels inside `clip`
/// are touched.
///
/// What lies beneath is `beneath`, read off the screen before the window
/// was drawn: the shell or the windows under it, with their shadows. Where
/// it was not read, the shell's own pixels stand in for it.
fn round_window_corners(
    win: &Window,
    rect: Rect,
    border: Option<[u8; 3]>,
    clip: Rect,
    beneath: Option<&Beneath>,
) {
    if win.id == 6 {
        return;
    }
    let squares = window_corner_squares(rect);
    let r = squares[0].w;
    if r < 2 {
        return;
    }
    let beneath = beneath.filter(|b| b.r == r);
    let shell = (*SHELL_PIXELS.lock())
        .and_then(|(off, sw, sh, sx, sy)| Some((surf_slice(off, sw, sh)?, sw, sh, sx, sy)));
    if beneath.is_none() && shell.is_none() {
        // Nothing known to show outside the arcs.
        return;
    }
    let radius = r as f32;
    // The center of each corner's arc within its square.
    let centers = [(radius, radius), (0.0, radius), (radius, 0.0), (0.0, 0.0)];
    for (corner, (square, (ax, ay))) in squares.into_iter().zip(centers).enumerate() {
        let Some(cl) = rect_intersect(square, clip) else {
            continue;
        };
        let (cx, cy) = (square.x, square.y);
        let mut patch = [0u32; (CORNER_MAX * CORNER_MAX) as usize];
        for j in cl.y - cy..cl.y + cl.h - cy {
            for i in cl.x - cx..cl.x + cl.w - cx {
                let (dx, dy) = (i as f32 + 0.5 - ax, j as f32 + 0.5 - ay);
                let dist = libm::sqrtf(dx * dx + dy * dy);
                // How much of the pixel lies outside the arc, and on its line.
                let out = (dist - radius + 0.5).clamp(0.0, 1.0);
                let line = if border.is_some() {
                    (1.0 - (dist - (radius - 0.5)).abs()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let alpha = out + line * (1.0 - out);
                if alpha <= 0.0 {
                    continue;
                }
                let (x, y) = (cx + i, cy + j);
                let below = beneath
                    .and_then(|b| b.at(corner, x, y, square))
                    .or_else(|| {
                        let (under, sw, sh, sx, sy) = shell.as_ref()?;
                        let (ux, uy) = (x - sx, y - sy);
                        (ux >= 0 && uy >= 0 && ux < *sw && uy < *sh)
                            .then(|| under[(uy * sw + ux) as usize])
                    })
                    .unwrap_or(0);
                let edge = border.unwrap_or([0; 3]);
                let mix = |shift: u32, e: u8| -> u32 {
                    let b = ((below >> shift) & 0xFF) as f32;
                    // The line where the pixel is inside, what lies beneath outside.
                    let inside = line * (1.0 - out);
                    ((e as f32 * inside + b * out) / alpha + 0.5) as u32 & 0xFF
                };
                patch[(j * r + i) as usize] = (((alpha * 255.0 + 0.5) as u32) << 24)
                    | (mix(16, edge[0]) << 16)
                    | (mix(8, edge[1]) << 8)
                    | mix(0, edge[2]);
            }
        }
        let start = ((cl.y - cy) * r + (cl.x - cx)) as usize;
        fb::blit_surface_8888(cl.x, cl.y, cl.w, cl.h, &patch[start..], r as usize, false);
    }
}

/// Reallocate client surface to the new size (cw,ch). Returns true on success.
pub fn surface_realloc(win: &mut Window, cw: i32, ch: i32) -> bool {
    // keep old
    let old_off = win.surf_off;
    let old_w = win.surf_w;
    let old_h = win.surf_h;
    let old = super::surface_pool::Backing {
        offset: old_off,
        width: old_w,
        height: old_h,
    };
    if let Some(backing) = super::manager::surf_reserve_resize(old, cw, ch) {
        if backing == old {
            return true;
        }
        if backing.width == 0 || backing.height == 0 {
            win.surf_w = 0;
            win.surf_h = 0;
            return true;
        }
        let new_off = backing.offset;
        // set new first so seed_surface uses new dims
        win.surf_off = new_off;
        win.surf_w = cw;
        win.surf_h = ch;
        // clear new surface first, then copy overlap from old to new (non-scaling)
        seed_surface(win);
        if old_w > 0 && old_h > 0 {
            // Use immutable source slice and mutable destination to avoid two &mut to the pool
            if let (Some(src), Some(dst)) = (
                surf_slice(old_off, old_w, old_h),
                surf_slice_mut(new_off, cw, ch),
            ) {
                let copy_w = core::cmp::min(old_w, cw) as usize;
                let copy_h = core::cmp::min(old_h, ch) as usize;
                let src_stride = old_w as usize;
                let dst_stride = cw as usize;
                for y in 0..copy_h {
                    let srow = y * src_stride;
                    let drow = y * dst_stride;
                    // safe within the same mutable slice regions
                    dst[drow..(copy_w + drow)].copy_from_slice(&src[srow..(copy_w + srow)]);
                }
            }
        }
        true
    } else {
        false
    }
}

/// The rectangle a window at `rect` draws and has its corners rounded by:
/// its frame, or the whole buffer of a client that draws its own.
fn corner_rect(win: &Window, rect: Rect) -> Rect {
    if win.has_server_chrome() {
        rect
    } else {
        win.client_rect_for(rect)
    }
}

/// A fully painted shell needs neither a background clear nor a read and
/// blend at each pixel. Check the actual alpha words, including after a
/// resize or during a transition. External windows keep their own rules.
fn copy_opaque_shell(win: &Window, dest: Rect, area: Rect) -> bool {
    if win.id != super::SHELL_WINDOW_ID
        || win.ext.is_some()
        || area.x < 0
        || area.y < 0
        || area.w <= 0
        || area.h <= 0
        || win.surf_w < dest.w
        || win.surf_h < dest.h
    {
        return false;
    }
    let Some(pixels) = surf_slice(win.surf_off, win.surf_w, win.surf_h) else {
        return false;
    };
    let stride = win.surf_w as usize;
    let off = (area.y - dest.y) as usize * stride + (area.x - dest.x) as usize;
    let src = &pixels[off..];
    if !super::owned_alpha::opaque_rows(src, stride, area.w as usize, area.h as usize) {
        return false;
    }
    fb::blit_argb8888_opaque(area.x, area.y, area.w, area.h, src, stride)
}

pub fn draw_window_solid_with_rect_focus(win: &Window, rect: Rect, focused: bool) {
    let minimum = if win.has_server_chrome() { 2 } else { 0 };
    if !win.visible {
        return;
    }
    if rect.w <= minimum || rect.h <= minimum {
        return;
    }
    let everywhere = Rect {
        x: 0,
        y: 0,
        w: i32::MAX / 2,
        h: i32::MAX / 2,
    };
    draw_window_shadow(win, rect, everywhere);
    let dest = win.client_rect_for(rect);
    let beneath = corners_beneath(win, corner_rect(win, rect), everywhere);
    let owned_premult_covers = win.ext.is_none()
        && win.owned_alpha == super::owned_alpha::OwnedSurfaceAlpha::Premultiplied
        && win.surf_w >= dest.w
        && win.surf_h >= dest.h;
    let copied = copy_opaque_shell(win, dest, dest);
    if !copied
        && !ext_covers_client(win, dest.w, dest.h)
        && !owned_premult_covers
        && !is_bare_client(win)
    {
        fb::fill_rect_rgb(dest.x, dest.y, dest.w, dest.h, client_bg_color(win));
    }
    if let Some(ext) = win.ext {
        if !ext.is_null() {
            let bw = core::cmp::min(dest.w, ext.w);
            let bh = core::cmp::min(dest.h, ext.h);
            let stride = ext.stride.max(0) as usize;
            if bw > 0 && bh > 0 && stride > 0 {
                let total = (ext.h.max(0) as usize).saturating_mul(stride);
                // SAFETY: caller guarantees ext.pixels points to at least h*stride elements
                let src: &[u32] = unsafe { core::slice::from_raw_parts(ext.pixels, total) };
                fb::blit_client_8888(dest.x, dest.y, bw, bh, src, stride, ext.opaque);
            }
        }
    } else if !copied && win.surf_w > 0 && win.surf_h > 0 {
        let bw = core::cmp::min(dest.w, win.surf_w);
        let bh = core::cmp::min(dest.h, win.surf_h);
        if bw > 0 && bh > 0 {
            if let Some(pix) = surf_slice(win.surf_off, win.surf_w, win.surf_h) {
                if win.owned_alpha == super::owned_alpha::OwnedSurfaceAlpha::Premultiplied {
                    fb::blit_premultiplied_argb8888(
                        dest.x,
                        dest.y,
                        bw,
                        bh,
                        pix,
                        win.surf_w as usize,
                    );
                } else {
                    fb::blit_rgba8888(dest.x, dest.y, bw, bh, pix, win.surf_w as usize);
                }
            }
        }
    }
    if !win.has_server_chrome() {
        round_window_corners(
            win,
            corner_rect(win, rect),
            None,
            everywhere,
            beneath.as_ref(),
        );
        return;
    }
    // title bar and border
    draw_title_bar_modern(win, rect, focused, everywhere);
    let border = window_chrome().border[usize::from(focused)];
    fb::fill_rect_rgb(rect.x, rect.y, rect.w, 1, border);
    fb::fill_rect_rgb(rect.x, rect.y + rect.h - 1, rect.w, 1, border);
    fb::fill_rect_rgb(rect.x, rect.y, 1, rect.h, border);
    fb::fill_rect_rgb(rect.x + rect.w - 1, rect.y, 1, rect.h, border);
    round_window_corners(win, rect, Some(border), everywhere, beneath.as_ref());
}

#[inline]
fn rect_intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = core::cmp::max(a.x, b.x);
    let y0 = core::cmp::max(a.y, b.y);
    let x1 = core::cmp::min(a.x + a.w, b.x + b.w);
    let y1 = core::cmp::min(a.y + a.h, b.y + b.h);
    if x0 < x1 && y0 < y1 {
        Some(Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    } else {
        None
    }
}

/// Clipped variant: draw only inside `clip` rectangle. Draws the window's
/// shadow too, over what lies under it there.
pub fn draw_window_solid_with_rect_focus_clip(win: &Window, rect: Rect, focused: bool, clip: Rect) {
    draw_window_shadow(win, rect, clip);
    draw_window_frame_clip(win, rect, focused, clip);
}

/// The window without its shadow, inside `clip`: the client, the title bar
/// and the border.
fn draw_window_frame_clip(win: &Window, rect: Rect, focused: bool, clip: Rect) {
    let minimum = if win.has_server_chrome() { 2 } else { 0 };
    if !win.visible {
        return;
    }
    let mut rect = rect;
    let mut clip = clip;
    if let Some((_w, h)) = fb::fb_size() {
        let reserved_y = reserved_start_y(h as i32);
        if rect.y >= reserved_y {
            return;
        }
        let max_h = (reserved_y - rect.y).max(0);
        if rect.h > max_h {
            rect.h = max_h;
        }
        if rect.h <= minimum {
            return;
        }
        if clip.y >= reserved_y {
            return;
        }
        let clip_h = (reserved_y - clip.y).max(0);
        if clip.h > clip_h {
            clip.h = clip_h;
        }
    }
    if rect.w <= minimum || rect.h <= minimum {
        return;
    }
    if clip.w <= 0 || clip.h <= 0 {
        return;
    }
    let drawn = corner_rect(win, rect);
    if rect_intersect(drawn, clip).is_none() {
        return;
    }
    let beneath = corners_beneath(win, drawn, clip);

    let surfv2_active = crate::ui::surfv2::is_active_for(win.id);
    let client = win.client_rect_for(rect);
    let ext_covers = ext_covers_client(win, client.w, client.h) || is_bare_client(win);
    let owned_premult_covers = win.ext.is_none()
        && win.owned_alpha == super::owned_alpha::OwnedSurfaceAlpha::Premultiplied
        && win.surf_w >= client.w
        && win.surf_h >= client.h;
    if let Some(cl) = rect_intersect(client, clip) {
        let copied = !surfv2_active && copy_opaque_shell(win, client, cl);
        if !copied && !surfv2_active && !ext_covers && !owned_premult_covers {
            fb::fill_rect_rgb(cl.x, cl.y, cl.w, cl.h, client_bg_color(win));
        }
        if surfv2_active {
            if let Some((ptr, stride, bw, bh)) = crate::ui::surfv2::backbuffer_ref(win.id) {
                let bw = core::cmp::min(client.w, bw as i32);
                let bh = core::cmp::min(client.h, bh as i32);
                let dest = Rect {
                    x: client.x,
                    y: client.y,
                    w: bw,
                    h: bh,
                };
                if bw > 0 && bh > 0 && stride > 0 {
                    if let Some(cl) = rect_intersect(dest, clip) {
                        let ix = cl.x.max(dest.x);
                        let iy = cl.y.max(dest.y);
                        let iw = cl.w;
                        let ih = cl.h;
                        let sx = (ix - dest.x).max(0) as usize;
                        let sy = (iy - dest.y).max(0) as usize;
                        let off = sy.saturating_mul(stride).saturating_add(sx);
                        let total = (bh as usize).saturating_mul(stride);
                        let base: &[u32] = unsafe { core::slice::from_raw_parts(ptr, total) };
                        if off < base.len() {
                            let src = &base[off..];
                            fb::blit_rgba8888(ix, iy, iw, ih, src, stride);
                        }
                    }
                }
            }
        } else if let Some(ext) = win.ext {
            if !ext.is_null() {
                let bw = core::cmp::min(client.w, ext.w);
                let bh = core::cmp::min(client.h, ext.h);
                let dest = Rect {
                    x: client.x,
                    y: client.y,
                    w: bw,
                    h: bh,
                };
                let stride = ext.stride.max(0) as usize;
                if bw > 0 && bh > 0 && stride > 0 {
                    if let Some(cl) = rect_intersect(dest, clip) {
                        let ix = cl.x.max(dest.x);
                        let iy = cl.y.max(dest.y);
                        let iw = cl.w;
                        let ih = cl.h;
                        let sx = (ix - dest.x).max(0) as usize;
                        let sy = (iy - dest.y).max(0) as usize;
                        let off = sy.saturating_mul(stride).saturating_add(sx);
                        let total = (ext.h.max(0) as usize).saturating_mul(stride);
                        let base: &[u32] =
                            unsafe { core::slice::from_raw_parts(ext.pixels, total) };
                        if off < base.len() {
                            let src = &base[off..];
                            fb::blit_client_8888(ix, iy, iw, ih, src, stride, ext.opaque);
                        }
                    }
                }
            }
        } else if !copied && win.surf_w > 0 && win.surf_h > 0 {
            let bw = core::cmp::min(client.w, win.surf_w);
            let bh = core::cmp::min(client.h, win.surf_h);
            let dest = Rect {
                x: client.x,
                y: client.y,
                w: bw,
                h: bh,
            };
            if bw > 0 && bh > 0 {
                if let Some(pix) = surf_slice(win.surf_off, win.surf_w, win.surf_h) {
                    if let Some(cl) = rect_intersect(dest, clip) {
                        let ix = cl.x.max(dest.x);
                        let iy = cl.y.max(dest.y);
                        let iw = cl.w;
                        let ih = cl.h;
                        let sx = (ix - dest.x).max(0) as usize;
                        let sy = (iy - dest.y).max(0) as usize;
                        let off = sy * (win.surf_w as usize) + sx;
                        let src = &pix[off..];
                        if win.owned_alpha == super::owned_alpha::OwnedSurfaceAlpha::Premultiplied {
                            fb::blit_premultiplied_argb8888(
                                ix,
                                iy,
                                iw,
                                ih,
                                src,
                                win.surf_w as usize,
                            );
                        } else {
                            fb::blit_rgba8888(ix, iy, iw, ih, src, win.surf_w as usize);
                        }
                    }
                }
            }
        }
    }

    if !win.has_server_chrome() {
        round_window_corners(win, drawn, None, clip, beneath.as_ref());
        return;
    }
    draw_title_bar_modern(win, rect, focused, clip);
    let border = window_chrome().border[usize::from(focused)];
    let rct = rect;
    if let Some(cl) = rect_intersect(
        Rect {
            x: rct.x,
            y: rct.y,
            w: rct.w,
            h: 1,
        },
        clip,
    ) {
        fb::fill_rect_rgb(cl.x, cl.y, cl.w, cl.h, border);
    }
    if let Some(cl) = rect_intersect(
        Rect {
            x: rct.x,
            y: rct.y + rct.h - 1,
            w: rct.w,
            h: 1,
        },
        clip,
    ) {
        fb::fill_rect_rgb(cl.x, cl.y, cl.w, cl.h, border);
    }
    if let Some(cl) = rect_intersect(
        Rect {
            x: rct.x,
            y: rct.y,
            w: 1,
            h: rct.h,
        },
        clip,
    ) {
        fb::fill_rect_rgb(cl.x, cl.y, cl.w, cl.h, border);
    }
    if let Some(cl) = rect_intersect(
        Rect {
            x: rct.x + rct.w - 1,
            y: rct.y,
            w: 1,
            h: rct.h,
        },
        clip,
    ) {
        fb::fill_rect_rgb(cl.x, cl.y, cl.w, cl.h, border);
    }

    round_window_corners(win, rect, Some(border), clip, beneath.as_ref());
}

/// Draw window chrome only (title/border/shadow/buttons), excluding client content.
pub fn draw_window_chrome_with_rect_focus(win: &Window, rect: Rect, focused: bool) {
    let clip = window_chrome_whole_clip(rect);
    draw_window_chrome_with_rect_focus_clip(win, rect, focused, clip);
}

/// Everywhere the frame of a window at `rect` may be drawn: the screen
/// above the reserved rows.
pub fn window_chrome_whole_clip(rect: Rect) -> Rect {
    if let Some((fbw, fbh)) = fb::fb_size() {
        Rect {
            x: 0,
            y: 0,
            w: fbw as i32,
            h: reserved_start_y(fbh as i32),
        }
    } else {
        Rect {
            x: rect.x - 4,
            y: rect.y - 4,
            w: rect.w + 8,
            h: rect.h + 8,
        }
    }
}

/// Clipped chrome-only draw used by gpu_full compose path to avoid re-blitting client surfaces.
pub fn draw_window_chrome_with_rect_focus_clip(
    win: &Window,
    rect: Rect,
    focused: bool,
    clip: Rect,
) {
    if !win.visible || !win.has_server_chrome() {
        return;
    }
    if rect.w <= 2 || rect.h <= 2 || clip.w <= 0 || clip.h <= 0 {
        return;
    }
    // The shadow once over all of `clip`: the strips below overlap, and a
    // shadow drawn twice would be darker there.
    draw_window_shadow(win, rect, clip);
    // Title/top strip (+ buttons + title text)
    let title_clip = Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: (TITLE_BAR_H + 2).max(0),
    };
    if let Some(cl) = rect_intersect(title_clip, clip) {
        draw_window_frame_clip(win, rect, focused, cl);
    }
    // Left, right and bottom border
    let borders = [
        Rect {
            x: rect.x,
            y: rect.y,
            w: 1,
            h: rect.h,
        },
        Rect {
            x: rect.x + rect.w - 1,
            y: rect.y,
            w: 1,
            h: rect.h,
        },
        Rect {
            x: rect.x,
            y: rect.y + rect.h - 1,
            w: rect.w,
            h: 1,
        },
    ];
    for border in borders {
        if let Some(cl) = rect_intersect(border, clip) {
            draw_window_frame_clip(win, rect, focused, cl);
        }
    }
    // The client that the window's pixels do not reach (a resize that is
    // not committed yet) is drawn like an empty client, not left to what
    // lies under the window.
    for part in window_uncovered_client(win, rect) {
        if let Some(cl) = rect_intersect(part, clip) {
            draw_window_frame_clip(win, rect, focused, cl);
        }
    }
    // The bottom corners. The strips above are one pixel wide there, which
    // leaves the arc of the border undrawn and the client's square corner
    // showing outside it. Only the arc is drawn here: what lies inside it is
    // the client as the compositor drew it, and the border's own row and
    // column were rounded with their strips. What lies beneath the corner
    // is not on the screen here (the compositor drew this window's client
    // over it), so the shell stands in for it; the compositor draws the
    // corner squares once more as the windows lie (`draw_corners`).
    let border = window_chrome().border[usize::from(focused)];
    let mut frame = rect;
    if let Some((_w, h)) = fb::fb_size() {
        frame.h = frame.h.min(reserved_start_y(h as i32) - frame.y);
    }
    for (i, corner) in window_bottom_corners(frame).into_iter().enumerate() {
        let inner = Rect {
            x: corner.x + i32::from(i == 0),
            w: corner.w - 1,
            h: corner.h - 1,
            ..corner
        };
        if let Some(cl) = rect_intersect(inner, clip) {
            round_window_corners(win, frame, Some(border), cl, None);
        }
    }
}

// ------------------ Modern window chrome ------------------

const _: () = assert!(TITLE_BAR_H == fb::UI_SCALE.px(shell::ShellChromeV1::TITLE_H as i32));

/// The frame a window gets in the look in effect. It is the shell's, so that
/// the terminal's pane and a display without this window manager have the
/// same one. Its title band is as high as this window manager draws it, in
/// device pixels.
pub(crate) fn window_chrome() -> shell::ShellChromeV1 {
    let cfg = shell::shell_config();
    shell::ShellChromeV1 {
        title_h: TITLE_BAR_H.clamp(0, 255) as u8,
        ..shell::ShellChromeV1::of(&cfg.theme, cfg.accent())
    }
}

/// What a client area shows where nothing is drawn in it: the ground the
/// terminals have.
pub(super) fn plain_client_color() -> [u8; 3] {
    shell::shell_terminal_colors().ground
}

/// The color of a window's border, with the keyboard or without.
pub(crate) fn window_border_pixel(focused: bool) -> u32 {
    pack_rgb(window_chrome().border[usize::from(focused)])
}

/// Title bar rendered off-screen (flat fill, the buttons' marks in the
/// frame's ink, centered proportional title) and blitted opaquely. The GPU
/// takes the same pixels into its window texture (`stage_window_scene`).
pub(crate) fn window_title_pixels(
    win: &Window,
    rect: Rect,
    focused: bool,
) -> Option<(Rect, alloc::vec::Vec<u32>)> {
    if !win.has_server_chrome() {
        return None;
    }
    let bar = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        w: rect.w - 2,
        h: TITLE_BAR_H,
    };
    if bar.w <= 0 || bar.h <= 0 {
        return None;
    }
    let (w, h) = (bar.w as usize, bar.h as usize);
    let mut strip: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
    if strip.try_reserve_exact(w * h).is_err() {
        return None;
    }
    let chrome = window_chrome();
    let on = usize::from(focused);
    strip.resize(w * h, pack_rgb(chrome.title_bg[on]));
    // Hairline separating the bar from the client area.
    let hairline = pack_rgb(chrome.hairline);
    for px in strip[(h - 1) * w..].iter_mut() {
        *px = hairline;
    }
    let fg = chrome.title_ink[on];
    // The buttons show what they do with the shell's marks, in the frame's
    // ink: the color of the title, the one the framed terminal's band has
    // too. Where each is pressed is unchanged.
    let (minb, maxb, closeb) = button_rects_for_rect(rect);
    for (b, mark) in [minb, maxb, closeb]
        .into_iter()
        .zip(shell::ShellWindowMarkV1::ALL)
    {
        let center = (
            (b.x - bar.x) as f32 + b.w as f32 / 2.0,
            (b.y - bar.y) as f32 + b.h as f32 / 2.0,
        );
        let strength = shell::ShellChromeV1::MARK_STRENGTH[on];
        shell::draw_window_mark(&mut strip, w, h, mark, center, fg, strength);
    }
    let buttons = minb.x.min(maxb.x).min(closeb.x) - bar.x;
    let th = shell::shell_config().theme;
    shell::draw_window_title(&mut strip, w, h, th, win.title, fg, buttons);
    Some((bar, strip))
}

pub(super) fn draw_title_bar_modern(win: &Window, rect: Rect, focused: bool, clip: Rect) {
    if rect_intersect(
        Rect {
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: TITLE_BAR_H + 2,
        },
        clip,
    )
    .is_none()
    {
        return;
    }
    let Some((bar, strip)) = window_title_pixels(win, rect, focused) else {
        return;
    };
    let Some(visible) = rect_intersect(bar, clip) else {
        return;
    };
    let w = bar.w as usize;
    let sx = (visible.x - bar.x) as usize;
    let sy = (visible.y - bar.y) as usize;
    let src = &strip[sy * w + sx..];
    fb::blit_surface_8888(visible.x, visible.y, visible.w, visible.h, src, w, true);
}

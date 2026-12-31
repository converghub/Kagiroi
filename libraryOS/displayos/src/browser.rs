//! Browser adapter to the native Dawn software surface and bounded panel VM.
#[path = "ui/cursor_art.rs"]
mod cursor_art;
#[path = "ui/shell/mod.rs"]
mod shell;
#[path = "ui/text/vector.rs"]
pub mod vector;
pub mod ui {
    pub mod text {
        pub use crate::vector;
    }
}

use kwasmrt::wasmi_panel::PanelProgram;
use shell::{ShellProgramStateV1, ShellProgramV1, ShellSnapshotV1};
use std::cell::{Cell, RefCell};
#[path = "ui/terminal/ansi.rs"]
mod ansi;
#[path = "ui/terminal/blink.rs"]
mod blink;
#[path = "browser_frame.rs"]
mod browser_frame;
#[path = "browser_note.rs"]
mod browser_note;
#[path = "browser_pqc.rs"]
mod browser_pqc;
#[path = "browser_shell.rs"]
mod browser_shell;
#[path = "browser_terminal.rs"]
mod browser_terminal;
#[path = "browser_words.rs"]
mod browser_words;
#[path = "ui/terminal/cell_bounds.rs"]
mod cell_bounds;
#[path = "ui/terminal/lines.rs"]
mod lines;
#[path = "ui/terminal/marks.rs"]
mod marks;
#[path = "ui/terminal/pixel_cell.rs"]
mod pixel_cell;
#[path = "ui/terminal/unicode.rs"]
mod unicode;

/// One terminal cell with `density` device pixels to each of the grid's.
fn terminal_cell(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    glyph: browser_terminal::Glyph,
    colors: shell::ShellTerminalColorsV1,
    density: usize,
) {
    pixel_cell::draw_glyph_dense(
        buf,
        stride,
        at,
        (8 * density, 16 * density),
        glyph.width / 8,
        density,
        glyph.ink,
        colors.ground,
        glyph.ch,
    );
    if glyph.caret {
        let [r, g, b] = colors.caret;
        for y in at.1..at.1 + 16 * density {
            buf[y * stride + at.0..][..density].fill(u32::from_be_bytes([255, r, g, b]));
        }
    }
}

pub(super) const W: usize = 1024;
pub(super) const H: usize = 576;
const LIMIT: usize = 8192;
thread_local! {
    static INPUT: RefCell<[u8; LIMIT]> = const { RefCell::new([0; LIMIT]) };
    static FRAME: RefCell<Vec<u32>> = RefCell::new(vec![0; W * H]);
    static PROGRAM: RefCell<Option<PanelProgram>> = const { RefCell::new(None) };
    static VALUES: RefCell<[i32; 3]> = const { RefCell::new([0; 3]) };
    static EDIT_RECT: RefCell<[i32; 4]> = const { RefCell::new([0; 4]) };
}

// The note editor and the desktop render the same sampled panel. A document
// carries its definition and requested side; the desktop owns the other panels.
#[derive(Clone, Copy)]
struct NotePanel {
    definition: shell::ShellCustomPanelV1,
    side: shell::ShellSideV1,
    sample: ShellProgramV1,
}

thread_local! {
    static NOTE_PANEL: RefCell<Option<NotePanel>> = const { RefCell::new(None) };
}

fn place_note_panel(
    mut config: shell::ShellConfigV1,
    note: Option<NotePanel>,
) -> Option<shell::ShellConfigV1> {
    let existing = config.panel_by_name("notes");
    if let Some(kind) = existing
        && config.custom_panel(kind)?.program.as_str() != "notes.wasm"
    {
        return note.is_none().then_some(config);
    }
    let Some(note) = note else {
        return Some(config.without_custom("notes").unwrap_or(config));
    };
    config = config.with_custom(note.definition)?.with_side(note.side);
    if existing.is_none() {
        let kind = config.panel_by_name("notes")?;
        if let Some(first) = config.panels.iter().find(|slot| slot.enabled) {
            config = config.with_panel_dropped(kind, first.kind);
        }
    }
    Some(config)
}

fn update_note_panel(next: Option<NotePanel>) -> Option<()> {
    NOTE_PANEL.with_borrow_mut(|current| {
        let identity = |panel: Option<NotePanel>| panel.map(|p| (p.definition, p.side));
        let cfg = shell::shell_config();
        let needs_slot = next.is_some() && cfg.panel_by_name("notes").is_none();
        if (identity(*current) != identity(next) || needs_slot)
            && let Some(placed) = place_note_panel(cfg, next)
            && !shell::set_shell_config(placed)
        {
            return None;
        }
        *current = next;
        Some(())
    })
}

// Report a collapsed column separately from a name collision or a full
// layout. The metric in the editor remains usable in a compact shell.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_note_placement() -> u32 {
    NOTE_PANEL.with_borrow(|note| {
        let cfg = shell::shell_config();
        let Some(kind) = cfg.panel_by_name("notes") else {
            return 0;
        };
        if !note.is_some_and(|p| cfg.custom_panel(kind) == Some(&p.definition)) {
            return 0;
        }
        match desktop_layout(&cfg) {
            Some(layout) if layout.panel_rect(kind).is_some() => 1,
            Some(layout) if layout.is_compact() => 2,
            _ => 0,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn input_buffer() -> *mut u8 {
    INPUT.with_borrow_mut(|buf| buf.as_mut_ptr())
}

thread_local! {static OUTLINE_BYTES: RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};}

#[unsafe(no_mangle)]
pub extern "C" fn ui_outline_needed() -> bool {
    vector::needs_outline()
}

#[unsafe(no_mangle)]
pub extern "C" fn ui_outline_buffer(size: usize) -> *mut u8 {
    if !(1..=8 * 1024 * 1024).contains(&size) {
        return core::ptr::null_mut();
    }
    OUTLINE_BYTES.with_borrow_mut(|buf| {
        buf.clear();
        if buf.try_reserve_exact(size).is_err() {
            return core::ptr::null_mut();
        }
        buf.resize(size, 0);
        buf.as_mut_ptr()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn ui_outline_install() -> bool {
    let installed = vector::install_outline(OUTLINE_BYTES.take());
    if installed {
        // The atlas holds the glyphs drawn before the outlines arrived.
        INK.set(None);
        browser_note::clear();
        browser_frame::forget_frame();
    }
    installed
}

// The compiler writes back into the bounded transfer area. load_panel uses
// the regular panel VM, exactly as for a module read from a native file.
#[unsafe(no_mangle)]
pub extern "C" fn compile_note_panel(fields: usize) -> usize {
    INPUT.with_borrow_mut(|buf| {
        let Some(wasm) = buf.get(..fields).and_then(kwasmrt::note_panel::compile) else {
            return 0;
        };
        let Some(output) = buf.get_mut(..wasm.len()) else {
            return 0;
        };
        output.copy_from_slice(&wasm);
        wasm.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn load_panel(len: usize) -> u32 {
    let next = if len == 0 {
        None
    } else {
        let program = INPUT.with_borrow(|buf| PanelProgram::load(buf.get(..len)?).ok());
        let Some(program) = program else { return 0 };
        Some(program)
    };
    PROGRAM.set(next);
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn panel_values() -> *const i32 {
    VALUES.with_borrow(|v| v.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn editor_rect() -> *const i32 {
    EDIT_RECT.with_borrow(|r| r.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn render(config_len: usize, note_len: usize) -> *const u32 {
    render_note_update(config_len, note_len, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn render_note_update(
    config_len: usize,
    note_len: usize,
    policy: u32,
) -> *const u32 {
    if policy > 2 {
        return core::ptr::null();
    }
    INPUT
        .with_borrow(|buf| {
            let (config, rest) = buf.split_at_checked(config_len)?;
            let mut cfg = shell::parse_shell_config(std::str::from_utf8(config).ok()?).ok()?;
            // A note is written on the desktop's own look. Its composition
            // says where the panel stands and what light falls on it.
            cfg.theme = shell::shell_config().theme;
            let note = std::str::from_utf8(rest.get(..note_len)?).ok()?;
            let layout = shell::shell_layout(W, H, &cfg, true, 8, 16)?;
            let rect = layout.term?;
            EDIT_RECT.set([rect.x, rect.y, rect.w, rect.h]);

            let mut snapshot = ShellSnapshotV1::EMPTY;
            let mut workspace_panel = None;
            if let Some(panel) = cfg.custom.first().filter(|panel| panel.is_defined()) {
                // The program receives only aggregate values for this selected note.
                let inputs = [
                    note.lines().count() as i64,
                    note.chars().count() as i64,
                    note.lines()
                        .filter(|s| s.trim_start().starts_with("- [ ]"))
                        .count() as i64,
                    note.lines()
                        .filter(|s| {
                            s.trim_start()
                                .get(..5)
                                .is_some_and(|p| p.eq_ignore_ascii_case("- [x]"))
                        })
                        .count() as i64,
                ];
                let values = PROGRAM.with_borrow_mut(|p| {
                    p.as_mut()?.sample(&inputs, panel.wanted_outputs()).ok()
                })?;
                VALUES.set([values[0] as i32, values[1] as i32, values[2] as i32]);
                snapshot.programs[0] = ShellProgramV1 {
                    state: ShellProgramStateV1::Ok,
                    values,
                };
                workspace_panel = Some(NotePanel {
                    definition: *panel,
                    side: cfg.side,
                    sample: snapshot.programs[0],
                });
            }
            update_note_panel(workspace_panel)?;
            browser_note::render(&layout, &snapshot, policy)
        })
        .unwrap_or(std::ptr::null())
}

const DESKTOP_WIDTH: usize = 3840;
const DESKTOP_HEIGHT: usize = 2160;
thread_local! {
    static SIZE: Cell<(usize, usize)> = const { Cell::new((DESKTOP_WIDTH, DESKTOP_HEIGHT)) };
    static STARTUP: Cell<shell::ShellStartupV1> = const { Cell::new(shell::ShellStartupV1::EMPTY) };
    static RENDERER: Cell<u32> = const { Cell::new(0) };
}

fn desktop_layout(cfg: &shell::ShellConfigV1) -> Option<shell::ShellLayoutV1> {
    let (w, h) = SIZE.get();
    let ui = shell::shell_ui();
    // As the native display lays its shell out: windows get Dawn's frame,
    // the work area is split into the panes the user made, and it shows
    // the view the user picked.
    shell::shell_viewport_layout(w, h, cfg, true, 8, 16).map(|layout| {
        layout
            .with_chrome(shell::ShellChromeV1::of(&cfg.theme, cfg.accent()))
            .with_panes(ui.panes)
            .with_view(ui.view)
    })
}

// A browser may submit its first frame at a smaller viewport. Avoid
// allocating an unused UHD backing store on every phone and worker.
fn desktop_backing(p: &mut Vec<u32>, pixels: usize) -> bool {
    if p.try_reserve_exact(pixels.saturating_sub(p.len())).is_err() {
        return false;
    }
    p.resize(pixels, 0);
    true
}

/// Validate the entire surface before dropping resources belonging to the old size.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_resize(width: usize, height: usize) -> bool {
    if SIZE.get() == (width, height) {
        return true;
    }
    if !(320..=4096).contains(&width)
        || !(shell::SHELL_MIN_H..=4096).contains(&height)
        || width * height > DESKTOP_WIDTH * DESKTOP_HEIGHT
        || shell::shell_viewport_layout(width, height, &shell::shell_config(), true, 8, 16)
            .is_none()
    {
        return false;
    }
    if !DESKTOP_PIXELS.with_borrow_mut(|p| desktop_backing(p, width * height)) {
        return false;
    }
    SIZE.set((width, height));
    POINTER.set(-1);
    INK.set(None);
    browser_frame::forget_surface();
    desktop_release_boot();
    true
}

thread_local! {
    /// Device pixels to each pixel of the shell, as the page's display has them.
    static DENSITY: Cell<u32> = const { Cell::new(1) };
}

/// Sets how many device pixels the page shows for each of the shell's
/// (1 to 3). The layout stays in the shell's pixels; the brushes a frame
/// records are in device pixels from the next one on.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_density(density: u32) -> bool {
    if !(1..=shell::INK_MAX_DENSITY).contains(&density) {
        return false;
    }
    if DENSITY.replace(density) != density {
        INK.set(None);
        browser_frame::forget_surface();
        desktop_release_boot();
    }
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_renderer(kind: u32) {
    RENDERER.set(kind);
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_startup(
    display: u32,
    paint: u32,
    console: u32,
    input: u32,
    gpu: u32,
    storage: u32,
    ready: u32,
) {
    STARTUP.set(shell::ShellStartupV1 {
        at_ms: [display, paint, console, input, gpu, storage, ready].map(u64::from),
    });
}

/// Record the native boot table as brushes, at the page's density.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_boot_table_commands(now: u32) -> bool {
    let (w, h) = SIZE.get();
    let frame = shell::ShellBootFrameV1 {
        now_ms: u64::from(now),
        startup: STARTUP.get(),
    };
    browser_frame::forget_frame();
    record_with_atlas(shell::ShellThemeV1::MIDNIGHT, w, h, |list| {
        shell::shell_boot_draw_list(list, &frame)
    })
}

/// Paint the native boot table while the remaining services are starting.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_boot_table(now: u32) -> *const u32 {
    let (w, h) = SIZE.get();
    DESKTOP_PIXELS.with_borrow_mut(|pixels| {
        if !desktop_backing(pixels, w * h) {
            return std::ptr::null();
        }
        let frame = shell::ShellBootFrameV1 {
            now_ms: u64::from(now),
            startup: STARTUP.get(),
        };
        shell::render_shell_boot_frame(pixels, w, h, &frame, true);
        pixels.iter_mut().for_each(|pixel| *pixel = rgba(*pixel));
        pixels.as_ptr()
    })
}

const START_PROMPT: &str = "kagi-sh> ";
const MAX_TRANSCRIPT: usize = 8192;

#[derive(Default)]
struct Desktop {
    editor: browser_terminal::Editor,
    saved: Option<Vec<u8>>,
    pending: Option<Vec<u8>>,
    output: String,
    writable: bool,
    // The display worker numbers requests across all tabs of this session.
    last_ticket: u32,
}

impl shell::CompositionIo for Desktop {
    fn write(&mut self, text: &str) {
        self.output.push_str(text);
    }
    fn unplaced(&mut self, before: &shell::ShellConfigV1, after: &shell::ShellConfigV1) {
        let size = SIZE.get();
        for name in shell::shell_newly_unplaced_panels(size, true, (8, 16), before, after) {
            self.output.push_str("shell: ");
            self.output.push_str(name);
            self.output
                .push_str(" を置く場所がありません。パネルを切るか上へ動かしてください\n");
        }
    }
    fn refresh(&mut self) {}
    fn snapshot(&self) -> shell::ShellSnapshotV1 {
        browser_shell::last_snapshot()
    }
    fn screen_command(&mut self, sub: &str, a: Option<&str>, b: Option<&str>) -> bool {
        let mut ui = shell::shell_ui();
        match (sub, a, b) {
            ("view", Some(view), None) => {
                let Some(view) = shell::ShellViewV1::from_name(view) else {
                    return false;
                };
                ui.view = view;
                if view == shell::ShellViewV1::City {
                    browser_shell::record_ui(ui);
                    return true;
                }
            }
            ("edit", Some(state @ ("on" | "off")), None) => ui.edit = state == "on",
            ("palette", None, None) => {
                ui = shell::shell_palette_toggled(shell::shell_config(), ui).ui
            }
            ("fps", None, None) => {
                let snap = browser_shell::last_snapshot();
                self.write(&format!("renderer {}\npresented in the last second: {} frames\nlast frame drawn in: {} us\n", renderer_name(),snap.fps,snap.frame_us));
            }
            _ => return false,
        }
        shell::set_shell_ui(ui);
        true
    }
    fn save(&mut self, config: &shell::ShellConfigV1) -> &'static str {
        let mut text = String::new();
        if !self.writable || shell::write_shell_config(config, &mut text).is_err() {
            return "shell: 保存できませんでした\n";
        }
        self.pending = Some(text.into_bytes());
        "構成を保存しました。\n"
    }
    fn load(&mut self) -> Result<Vec<u8>, ()> {
        self.saved.clone().ok_or(())
    }
}
thread_local! {
    static DESKTOP:RefCell<Desktop>=RefCell::new(Desktop::default());
    static LINUX: Cell<bool> = const { Cell::new(true) };
    static DESKTOP_PIXELS: RefCell<Vec<u32>> = const {RefCell::new(Vec::new())};
}
// A desktop-open requests one immutable scene. The worker copies it before
// releasing these buffers; subsequent telemetry samples render only the final desktop.
struct BrowserBootScene {
    base: Vec<u32>,
    grains: std::sync::Arc<shell::GrainScene>,
    palette: [f32; 9],
}
thread_local! {
    static REQUEST_BOOT: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    static BROWSER_BOOT:RefCell<Option<BrowserBootScene>>=const{RefCell::new(None)};
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_request_boot() {
    REQUEST_BOOT.set(true);
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_grain_count_bytes() -> usize {
    BROWSER_BOOT.with_borrow(|v| v.as_ref().map_or(0, |s| s.grains.data.len()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_grain_bytes() -> *const u8 {
    BROWSER_BOOT.with_borrow(|v| {
        v.as_ref()
            .map_or(std::ptr::null(), |s| s.grains.data.as_ptr())
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_boot_pixels() -> *const u32 {
    BROWSER_BOOT.with_borrow(|v| v.as_ref().map_or(std::ptr::null(), |s| s.base.as_ptr()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_grain_palette() -> *const f32 {
    BROWSER_BOOT.with_borrow(|v| v.as_ref().map_or(std::ptr::null(), |s| s.palette.as_ptr()))
}
/// Paint the same immutable grain layer when the browser has no WebGL2, and
/// for readback comparisons at a caller-selected point on the animation clock.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_sample_boot(seconds: f32) -> *const u32 {
    let (width, height) = SIZE.get();
    if !seconds.is_finite() {
        return std::ptr::null();
    }
    thread_local! {static SAMPLE:RefCell<Vec<u32>>=const{RefCell::new(Vec::new())};}
    BROWSER_BOOT.with_borrow(|state| {
        let Some(s) = state else {
            return std::ptr::null();
        };
        SAMPLE.with_borrow_mut(|image| {
            image.clear();
            image.extend(s.base.iter().copied().map(rgba));
            if !shell::paint_grain_reference(
                image,
                width,
                height,
                [0, 0, width as i32, height as i32],
                2,
                seconds.clamp(0., 1.6),
                s.grains.palette,
                &s.grains.data,
            ) {
                return std::ptr::null();
            }
            for pixel in image.iter_mut() {
                *pixel = rgba(*pixel);
            }
            image.as_ptr()
        })
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_release_boot() {
    BROWSER_BOOT.with_borrow_mut(|s| *s = None);
}
fn rgba(pixel: u32) -> u32 {
    let [b, g, r, _] = pixel.to_le_bytes();
    u32::from_le_bytes([r, g, b, 255])
}
// One scratch sheet owned by this worker. The caller copies it before
// yielding. Keep INPUT, FRAME, the pointer and active composition untouched.
thread_local! {
    static COMPARISON: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_comparison(
    width: usize,
    density: usize,
    header: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    aa: u32,
    bb: u32,
    cc: u32,
    dd: u32,
) -> *const u32 {
    let th = desktop_layout(&shell::shell_config())
        .map_or(shell::ShellThemeV1::MIDNIGHT, |layout| layout.theme);
    COMPARISON.with_borrow_mut(|image| {
        if !shell::shell_draw_comparison(
            image,
            width,
            density,
            th,
            header.to_le_bytes(),
            [a, b, c, d],
            [aa, bb, cc, dd],
        ) {
            return std::ptr::null();
        }
        for pixel in image.iter_mut() {
            *pixel = rgba(*pixel);
        }
        image.as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_comparison_len() -> usize {
    COMPARISON.with_borrow(Vec::len)
}

// Positions are in the native surface coordinate space. Keep the base frame
// cursor-free so old pixels can be restored without a full desktop repaint.
thread_local! {
    static POINTER: std::cell::Cell<i32> = const { std::cell::Cell::new(-1) };
    static POINTER_PATCH: RefCell<[u32; 16 * 16]> = const { RefCell::new([0; 16 * 16]) };
}

/// The desktop's arrow, drawn to fit the 16-pixel patch the page puts at
/// the pointer: its point lands on the patch's first pixel.
fn pointer_arrow() -> std::rc::Rc<cursor_art::CursorImage> {
    thread_local! {
        static ARROW: std::rc::Rc<cursor_art::CursorImage> = std::rc::Rc::new(cursor_art::render(
            cursor_art::CursorArt::Arrow,
            16.0 / cursor_art::UNITS,
            cursor_art::CursorLook::DARK,
        ));
    }
    ARROW.with(std::rc::Rc::clone)
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_pointer(x: i32, y: i32) -> i32 {
    let (width, height) = SIZE.get();
    let origin = if (0..width as i32).contains(&x) && (0..height as i32).contains(&y) {
        y * width as i32 + x
    } else {
        -1
    };
    POINTER.replace(origin)
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_pointer_origin() -> i32 {
    POINTER.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_pointer_patch(origin: i32) -> *const u32 {
    let (width, height) = SIZE.get();
    if !(0..(width * height) as i32).contains(&origin) {
        return std::ptr::null();
    }
    let start = origin as usize;
    let visible = POINTER.get() == origin;
    DESKTOP_PIXELS.with_borrow(|pixels| {
        POINTER_PATCH.with_borrow_mut(|patch| {
            let ink = INK.with_borrow(|saved| {
                saved.as_ref().is_some_and(|(scene, theme)| {
                    scene.render_region(
                        patch.as_mut_slice(),
                        *theme,
                        shell::ShellRect {
                            x: (start % width) as i32,
                            y: (start / width) as i32,
                            w: 16,
                            h: 16,
                        },
                    )
                })
            });
            if !ink && pixels.len() != width * height {
                return std::ptr::null();
            }
            for y in 0..16.min(height - start / width) {
                for x in 0..16.min(width - start % width) {
                    let bg = if ink {
                        rgba(patch[y * 16 + x])
                    } else {
                        pixels[start + y * width + x]
                    };
                    patch[y * 16 + x] = if visible {
                        let [r, g, b, _] = bg.to_le_bytes();
                        let arrow = pointer_arrow();
                        let [r, g, b] = cursor_art::over(
                            [r, g, b],
                            arrow.pixel(x + arrow.hot.0, y + arrow.hot.1),
                        );
                        u32::from_le_bytes([r, g, b, 255])
                    } else {
                        bg
                    };
                }
            }
            patch.as_ptr()
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_saved_config(length: usize, initial: bool) -> bool {
    INPUT.with_borrow(|input| {
        let Some(bytes) = input.get(..length) else {
            return false;
        };
        let cfg = if length == 0 {
            shell::ShellConfigV1::DEFAULT
        } else {
            let Some(cfg) = std::str::from_utf8(bytes)
                .ok()
                .and_then(|s| shell::parse_shell_config(s).ok())
            else {
                return false;
            };
            cfg
        };
        if initial {
            let config = NOTE_PANEL.with_borrow(|note| place_note_panel(cfg, *note).unwrap_or(cfg));
            if !shell::set_shell_config_baseline(config) {
                return false;
            }
        }
        DESKTOP.with_borrow_mut(|desk| desk.saved = (!bytes.is_empty()).then(|| bytes.to_vec()));
        true
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_draft(length: usize, caret: usize) -> bool {
    INPUT.with_borrow(|input| {
        let Some(text) = input
            .get(..length)
            .and_then(|b| std::str::from_utf8(b).ok())
        else {
            return false;
        };
        if text.len() > 2048 || text.contains(['\n', '\r', '\0']) {
            return false;
        }
        DESKTOP.with_borrow_mut(|d| d.editor.set_draft(text, caret));
        true
    })
}
/// A command stays in the terminal that parsed it until the worker accepts
/// it. Launch authority and actual app availability stay with OrchestratorOS.
enum Request {
    Local,
    Launch(String),
    Apps,
    Linux(String),
    Terminal,
    Note,
}

impl Request {
    fn argument(&self) -> &str {
        match self {
            Self::Launch(name) | Self::Linux(name) => name,
            _ => "",
        }
    }
}

fn with_input(length: usize, use_text: impl FnOnce(&str) -> bool) -> bool {
    INPUT.with_borrow(|input| {
        input
            .get(..length)
            .and_then(|b| std::str::from_utf8(b).ok())
            .is_some_and(use_text)
    })
}

impl Desktop {
    fn parse(&mut self, line: &str) -> Request {
        let mut words = line.split_ascii_whitespace();
        let name = words.next().unwrap_or("");
        let arg = words.next();
        let extra = words.next().is_some();
        match name {
            "" => {}
            "clear" if arg.is_none() => self.editor.clear_screen(),
            "echo" => {
                // Display text locally, even in the distribution without a Linux shell.
                let text = line.trim_ascii_start()[name.len()..].trim_ascii_start();
                self.output.push_str(text);
                self.output.push('\n');
            }
            "help" if !extra => {
                self.output = browser_words::help(arg, LINUX.get());
                if !self.output.ends_with('\n') {
                    self.output.push('\n');
                }
            }
            "spawn" | "s" => match (arg, extra) {
                (None | Some("hello" | "posix" | "linux"), false) => {
                    return Request::Launch("hello_world".into());
                }
                (Some("ipc"), false) => return Request::Launch("proc_ipc_demo".into()),
                (Some("win" | "windows"), false) => return Request::Launch("win_hello".into()),
                _ => self.output.push_str("usage: spawn [hello|ipc|win]\n"),
            },
            "apps" if arg.is_none() => return Request::Apps,
            "run" => {
                if let Some(app) = arg
                    && !extra
                    && app.len() <= 64
                    && app
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return Request::Launch(app.into());
                }
                self.output.push_str("usage: run <app>  ·  apps\n");
            }
            "linux" if arg.is_none() => return Request::Terminal,
            "linux" => {
                // Only the first separator belongs to the launcher. Quotes,
                // tabs and trailing spaces are for the Linux shell to parse.
                return Request::Linux(line.trim_ascii_start()[name.len() + 1..].into());
            }
            "note" if arg.is_none() => return Request::Note,
            name if name.eq_ignore_ascii_case("theme") || name.eq_ignore_ascii_case("shell") => {
                let words: Vec<Vec<char>> = line
                    .split_ascii_whitespace()
                    .map(|word| word.chars().collect())
                    .collect();
                let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
                if name.eq_ignore_ascii_case("shell") {
                    shell::shell_composition_command(self, &tokens, tokens.len());
                } else if tokens.len() == 2
                    && let Some(preset) = shell::console_theme_alias(tokens[1])
                {
                    let theme: Vec<char> = "theme".chars().collect();
                    let value: Vec<char> = preset.chars().collect();
                    shell::shell_composition_command(self, &[tokens[0], &theme, &value], 3);
                } else {
                    self.output.push_str("usage: theme <dark|light|modern>\n");
                }
            }
            // The Linux terminal of the bundle takes the whole line, `|`, `>`
            // and `*` included. A bundle without one says so.
            name if browser_words::is_basic(name) => return Request::Linux(line.trim().into()),
            name => {
                self.output.push_str(name);
                self.output
                    .push_str(" というコマンドはありません。\nhelp でコマンドの一覧を出します。\n");
            }
        }
        Request::Local
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_command(length: usize, writable: bool) -> bool {
    DESKTOP.with_borrow_mut(|desk| {
        desk.editor.prepared = None;
        desk.pending = None;
        desk.output.clear();
        if desk.editor.ticket != 0 {
            return false;
        }
        with_input(length, |line| {
            // HTML maxlength counts UTF-16 units. Don't reject a Japanese
            // command that fit the input solely because UTF-8 takes more bytes.
            if line.encode_utf16().count() > 512 || line.contains(['\n', '\r', '\0']) {
                return false;
            }
            desk.writable = writable;
            let request = desk.parse(line);
            desk.editor.prepared = Some((line.into(), request));
            true
        })
    })
}

/// Whether the bundle brings the Linux terminal, for `help` and Tab.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_linux(included: bool) {
    LINUX.set(included);
}

/// Tab in the terminal: completes the name of a command at the caret, or
/// lists the names that start like it.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_complete() {
    DESKTOP.with_borrow_mut(|desk| {
        let editor = &mut desk.editor;
        let caret = editor.caret_at();
        let at = editor.draft.chars().take(caret).map(char::len_utf8).sum();
        let (before, after) = editor.draft.split_at(at);
        let (names, rest) = browser_words::complete(before, LINUX.get());
        let space = if names.len() == 1 { " " } else { "" };
        if rest.len() + space.len() > 0 {
            let draft = [before, rest, space, after].concat();
            editor.set_draft(&draft, caret + rest.len() + space.len());
        } else {
            editor.append_result(&names.join("  "));
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_request_kind() -> u32 {
    DESKTOP.with_borrow(
        |d| match d.editor.prepared.as_ref().map(|(_, request)| request) {
            None | Some(Request::Local) => 0,
            Some(Request::Launch(_)) => 1,
            Some(Request::Apps) => 2,
            Some(Request::Linux(_)) => 3,
            Some(Request::Terminal) => 4,
            Some(Request::Note) => 5,
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_request_ptr() -> *const u8 {
    DESKTOP.with_borrow(|d| {
        d.editor
            .prepared
            .as_ref()
            .map_or(std::ptr::null(), |(_, r)| r.argument().as_ptr())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_request_len() -> usize {
    DESKTOP.with_borrow(|d| {
        d.editor
            .prepared
            .as_ref()
            .map_or(0, |(_, r)| r.argument().len())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_ticket() -> u32 {
    DESKTOP.with_borrow(|d| d.editor.ticket)
}

/// A fresh ticket cannot be a late completion of an editor that was closed.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_begin(ticket: u32, length: usize) -> bool {
    with_input(length, |line| {
        DESKTOP.with_borrow_mut(|d| {
            if ticket <= d.last_ticket || !d.editor.accept(line, true) {
                return false;
            }
            d.last_ticket = ticket;
            d.editor.ticket = ticket;
            d.editor.committed(line, "");
            true
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_has_ticket(ticket: u32) -> bool {
    browser_shell::ticket_owner(ticket).is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_result(ticket: u32, length: usize) -> bool {
    let Some(index) = browser_shell::ticket_owner(ticket) else {
        return false;
    };
    with_input(length, |output| {
        browser_shell::with_editor_mut(index, |editor| {
            editor.ticket = 0;
            editor.append_result(output);
        })
        .is_some()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_history(direction: i32) -> bool {
    DESKTOP.with_borrow_mut(|d| d.editor.recall(direction))
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_caret() -> usize {
    DESKTOP.with_borrow(|d| d.editor.caret_at())
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_pending_len() -> usize {
    DESKTOP.with_borrow(|d| d.pending.as_ref().map_or(0, Vec::len))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_pending_ptr() -> *const u8 {
    DESKTOP.with_borrow(|d| d.pending.as_ref().map_or(std::ptr::null(), Vec::as_ptr))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_append(length: usize) -> bool {
    with_input(length, |line| {
        DESKTOP.with_borrow_mut(|d| {
            if !d.editor.accept(line, false) {
                return false;
            }
            if line.trim_ascii() != "clear" {
                d.editor.committed(line, &d.output);
            }
            true
        })
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_text_len() -> usize {
    DESKTOP.with_borrow(|d| d.editor.transcript.len())
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_text_ptr() -> *const u8 {
    DESKTOP.with_borrow(|d| d.editor.transcript.as_ptr())
}
const DESKTOP_READY: u32 = 1;
fn renderer_name() -> &'static str {
    match RENDERER.get() {
        2 => "WebGPU",
        1 => "WebGL 2",
        _ => "Canvas 2D",
    }
}

type CellKey = (browser_terminal::Glyph, [u8; 3], [u8; 3]);
thread_local! {
    static INK: RefCell<Option<(shell::ShellDrawList,shell::ShellThemeV1)>>=const{RefCell::new(None)};
    /// Where the atlas of `INK` holds each terminal cell drawn so far.
    static CELLS: RefCell<std::collections::BTreeMap<CellKey, (usize, usize)>> =
        const { RefCell::new(std::collections::BTreeMap::new()) };
    /// Counts the times the atlas started empty: tiles of an earlier
    /// generation are gone.
    static ATLAS_GENERATION: Cell<u32> = const { Cell::new(0) };
}

/// Records a frame with `build` into `INK`. The list it gets continues the
/// atlas of the frame before, so glyphs and cells keep their tiles; when
/// that atlas is full, or of another density, the frame is recorded again
/// on an empty one.
fn record_with_atlas(
    theme: shell::ShellThemeV1,
    width: usize,
    height: usize,
    mut build: impl FnMut(shell::ShellDrawList) -> Option<shell::ShellDrawList>,
) -> bool {
    let mut earlier = INK.take().map(|(list, _)| list);
    for _ in 0..2 {
        let mut list = shell::ShellDrawList::with_density(width, height, DENSITY.get());
        if !earlier.take().is_some_and(|e| list.continue_atlas(e)) {
            CELLS.with_borrow_mut(|cells| cells.clear());
            ATLAS_GENERATION.set(ATLAS_GENERATION.get().wrapping_add(1));
        }
        let fresh = list.atlas_tiles() == 0;
        if let Some(list) = build(list) {
            INK.set(Some((list, theme)));
            return true;
        }
        if fresh {
            break;
        }
    }
    false
}

/// Records the cells of terminal `index` in `grid` onto `list`, each cell an
/// image the atlas keeps. `caret` shows its caret.
fn record_cells(
    list: &mut shell::ShellDrawList,
    index: usize,
    grid: shell::ShellRect,
    colors: shell::ShellTerminalColorsV1,
    caret: bool,
) -> bool {
    CELLS.with_borrow_mut(|cells| {
        browser_shell::with_editor(index, |editor| {
            editor.visit(grid, colors, |x, y, mut glyph| {
                glyph.caret &= caret;
                let dst = shell::ShellRect {
                    x,
                    y,
                    w: glyph.width as i32,
                    h: 16,
                };
                let key = (glyph, colors.ground, colors.caret);
                let Some(tile) =
                    list.cell_image(dst, cells.get(&key).copied(), |pixels, stride, density| {
                        terminal_cell(pixels, stride, (0, 0), glyph, colors, density)
                    })
                else {
                    return false;
                };
                cells.insert(key, tile);
                true
            })
        })
        .unwrap_or(true)
    })
}

/// Records what the work area shows of the terminals: the shell's own in
/// its card, each further one as a window in Dawn's frame where it stands
/// (the whole work area, or its pane). The one with the keyboard shows its
/// caret when `caret` is set; a window that is `arriving` is not shown yet.
fn record_terminals(
    list: &mut shell::ShellDrawList,
    layout: &shell::ShellLayoutV1,
    caret: bool,
    arriving: Option<u16>,
) -> bool {
    let colors = shell::shell_config().terminal_colors();
    let active = browser_shell::active_terminal();
    for (index, place) in browser_shell::shown_terminals(layout, arriving) {
        let grid = match place {
            browser_shell::Place::Card(grid) => grid,
            browser_shell::Place::Window { rect, grid } => {
                shell::shell_draw_window(
                    list,
                    layout.theme,
                    &browser_shell::window_at_rest(index, rect, colors.ground),
                );
                grid
            }
        };
        if !record_cells(list, index, grid, colors, caret && index == active) {
            return false;
        }
    }
    true
}

/// Records one frame of the desktop at rest as brushes: the shell at
/// `layout` with the values of `snapshot` (`motion`: on their way from an
/// earlier one), the terminals with the caret when `caret` is set, and the
/// palette over them. With `dots`, those that carry quantities are returned
/// instead of recorded, for the scene that flies them into place.
fn record_desktop(
    layout: &shell::ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    motion: shell::ShellFrameMotion<'_>,
    caret: bool,
    mut dots: Option<&mut Vec<shell::ShellDotV1>>,
) -> bool {
    let (Ok(width), Ok(height)) = (usize::try_from(layout.w), usize::try_from(layout.h)) else {
        return false;
    };
    record_with_atlas(layout.theme, width, height, |list| {
        if let Some(taken) = dots.as_deref_mut() {
            taken.clear();
        }
        shell::shell_draw_list_onto(
            list,
            layout,
            snapshot,
            None,
            motion,
            dots.as_deref_mut(),
            |list| record_terminals(list, layout, caret, None),
        )
    })
}

/// Records the frame the stage made: everything `record_desktop` records,
/// in the frame's layout, with the window that gathers or comes apart and
/// what the pointer carries.
fn record_stage_frame(
    frame: &shell::ShellStageFrameV1,
    caret: bool,
    arriving: Option<u16>,
) -> bool {
    let layout = &frame.layout;
    let (Ok(width), Ok(height)) = (usize::try_from(layout.w), usize::try_from(layout.h)) else {
        return false;
    };
    record_with_atlas(layout.theme, width, height, |list| {
        shell::shell_draw_stage_frame(list, frame, browser_shell::carried(), |list| {
            record_terminals(list, layout, caret, arriving)
        })
    })
}

/// Paints the recorded frame with the shell's reference pixel kernels, for
/// a page without a GPU: the same frame the brushes describe, in the
/// shell's own pixels. Null when nothing is recorded at density 1.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_pixels() -> *const u32 {
    let (width, height) = SIZE.get();
    INK.with_borrow(|ink| {
        let Some((list, theme)) = ink.as_ref() else {
            return std::ptr::null();
        };
        if (list.width, list.height) != (width, height) {
            return std::ptr::null();
        }
        DESKTOP_PIXELS.with_borrow_mut(|pixels| {
            if !desktop_backing(pixels, width * height) {
                return std::ptr::null();
            }
            pixels.fill(0xFF00_0000);
            if !list.render_cpu(pixels, *theme) {
                return std::ptr::null();
            }
            pixels.iter_mut().for_each(|pixel| *pixel = rgba(*pixel));
            pixels.as_ptr()
        })
    })
}

/// The atlas of the recorded frame: how many texels a row has, how many
/// rows exist, which generation it is, how many tiles it holds and the
/// first row a later tile can still change. A page that holds the same
/// generation up to an earlier open row needs only the rows from there on,
/// and none at all while the tile count stands.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_generation() -> u32 {
    ATLAS_GENERATION.get()
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_tiles() -> u32 {
    INK.with_borrow(|s| s.as_ref().map_or(0, |(s, _)| s.atlas_tiles()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_open_row() -> usize {
    INK.with_borrow(|s| s.as_ref().map_or(0, |(s, _)| s.atlas_open_row()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_max_rows() -> usize {
    INK.with_borrow(|s| s.as_ref().map_or(0, |(s, _)| s.atlas_max_rows()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_density() -> u32 {
    INK.with_borrow(|s| s.as_ref().map_or(1, |(s, _)| s.density()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_count() -> usize {
    INK.with_borrow(|s| s.as_ref().map_or(0, |(s, _)| s.brushes.len()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_records() -> *const u8 {
    INK.with_borrow(|s| {
        s.as_ref()
            .map_or(std::ptr::null(), |(s, _)| s.brush_bytes().as_ptr())
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas() -> *const u32 {
    INK.with_borrow(|s| {
        s.as_ref()
            .map_or(std::ptr::null(), |(s, _)| s.atlas.as_ptr())
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_len() -> usize {
    INK.with_borrow(|s| s.as_ref().map_or(0, |(s, _)| s.atlas.len()))
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_ink_atlas_width() -> usize {
    INK.with_borrow(|s| {
        s.as_ref()
            .map_or(shell::INK_ATLAS_WIDTH, |(s, _)| s.atlas_width())
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_render(
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
) -> *const u32 {
    INK.with_borrow_mut(|s| *s = None);
    render_desktop(
        uptime_ms, clock_s, frame_us, phase, mounted, gate, listener, processes, inputs, fps,
        window, false,
    )
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_render_commands(
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
) -> bool {
    !render_desktop(
        uptime_ms, clock_s, frame_us, phase, mounted, gate, listener, processes, inputs, fps,
        window, true,
    )
    .is_null()
}
fn render_desktop(
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
    commands_only: bool,
) -> *const u32 {
    let (width, height) = SIZE.get();
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg) else {
        return std::ptr::null();
    };
    let snapshot = sampled(
        &cfg, &layout, uptime_ms, clock_s, frame_us, phase, mounted, gate, listener, processes,
        inputs, fps, window,
    );
    let colors = cfg.terminal_colors();
    if commands_only {
        browser_frame::forget_frame();
        let ok = record_desktop(
            &layout,
            &snapshot,
            shell::ShellFrameMotion::REST,
            true,
            None,
        );
        // This internal result is consumed only as readiness by the command entry point.
        return if ok { &DESKTOP_READY } else { std::ptr::null() };
    }
    DESKTOP_PIXELS.with_borrow_mut(|pixels| {
        if !desktop_backing(pixels, width * height) {
            return std::ptr::null();
        }
        shell::render_shell_base(pixels, &layout);
        let scene = if REQUEST_BOOT.replace(false) && layout.motion {
            let dots = shell::render_shell_values_without_dots(pixels, &layout, &snapshot);
            shell::boot_grain_scene(
                &layout,
                &shell::ShellBootFrameV1 {
                    now_ms: uptime_ms,
                    startup: snapshot.startup,
                },
                &dots,
            )
        } else {
            None
        };
        if scene.is_none() {
            shell::render_shell_values(pixels, &layout, &snapshot);
        }
        if let (Some(rect), None) = (layout.term, snapshot.ui.palette) {
            DESKTOP.with_borrow(|d| {
                d.editor.visit(rect, colors, |x, y, glyph| {
                    terminal_cell(pixels, width, (x as usize, y as usize), glyph, colors, 1);
                    true
                })
            });
        }
        shell::render_shell_palette(pixels, &layout, &snapshot);
        if let Some(grains) = scene {
            let base = pixels.iter().copied().map(rgba).collect();
            let palette = std::array::from_fn(|i| grains.palette[i / 3][i % 3]);
            shell::paint_grain_reference(
                pixels,
                width,
                height,
                [0, 0, width as i32, height as i32],
                2,
                1.6,
                grains.palette,
                &grains.data,
            );
            BROWSER_BOOT.with_borrow_mut(|s| {
                *s = Some(BrowserBootScene {
                    base,
                    grains,
                    palette,
                })
            });
        }
        for pixel in pixels.iter_mut() {
            *pixel = rgba(*pixel);
        }
        pixels.as_ptr()
    })
}

/// What the page's values make of the shell's snapshot: everything the
/// desktop shows that is not its layout.
fn sampled(
    cfg: &shell::ShellConfigV1,
    layout: &shell::ShellLayoutV1,
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
) -> ShellSnapshotV1 {
    let mut snapshot = ShellSnapshotV1::EMPTY;
    snapshot.live = phase != 0;
    snapshot.ui = shell::shell_ui();
    snapshot.startup = STARTUP.get();
    snapshot.anim_ms = uptime_ms;
    snapshot.gpu_active = RENDERER.get() != 0;
    snapshot.renderer_label = Some(renderer_name());
    snapshot.uptime_ms = uptime_ms;
    snapshot.wall_clock_s = clock_s;
    snapshot.orch_label = match phase {
        1 => "cold",
        2 => "identify",
        3 => "mount",
        4 => "run",
        5 => "degraded",
        6 => "recovery",
        _ => "--",
    };
    snapshot.storage_label = if mounted { "mounted" } else { "--" };
    snapshot.keeps = false;
    snapshot.gate_open = gate;
    snapshot.wayland_listener_ready = listener;
    snapshot.frame_us = frame_us;
    snapshot.input_devices = inputs;
    snapshot.process_count = processes;
    snapshot.fps = fps;
    if let Some(title) = match window {
        1 => Some("Kagiroi app"),
        2 => Some("Linux app"),
        _ => None,
    } {
        snapshot.window_count = 1;
        snapshot.wayland_toplevels = 1;
        snapshot.wayland_surfaces = 1;
        snapshot.windows[0] = shell::ShellWindowV1 {
            id: 1,
            title,
            visible: true,
            external: true,
            ..shell::ShellWindowV1::EMPTY
        };
    }
    for (slot, panel) in cfg.custom.iter().enumerate() {
        if !panel.program.is_empty() {
            snapshot.programs[slot] = NOTE_PANEL.with_borrow(|note| {
                note.filter(|p| p.definition == *panel).map_or(
                    ShellProgramV1 {
                        state: ShellProgramStateV1::Missing,
                        ..ShellProgramV1::OFF
                    },
                    |p| p.sample,
                )
            });
        }
    }
    shell::note_shell_programs(cfg, &snapshot.programs);
    if let Some(rect) = layout.term {
        // The card's scrollbar is the shell's own terminal's.
        snapshot.term_lines = browser_shell::with_editor(0, |editor| editor.scroll_range(rect))
            .unwrap_or(snapshot.term_lines);
    }
    browser_shell::record_snapshot(&mut snapshot);
    snapshot
}

/// What the recorded brushes are, to tell a frame that repeats the one
/// before: a digest of the records, the atlas they read and its generation.
fn ink_fingerprint() -> (u64, u32, u32) {
    INK.with_borrow(|ink| {
        ink.as_ref().map_or((0, 0, 0), |(list, _)| {
            let mut hash =
                0xcbf2_9ce4_8422_2325u64 ^ (list.width as u64) << 32 ^ list.height as u64;
            for word in list.brush_bytes().chunks_exact(8) {
                hash = (hash ^ u64::from_le_bytes(word.try_into().unwrap()))
                    .wrapping_mul(0x0000_0100_0000_01b3);
            }
            (
                hash,
                list.atlas_tiles() ^ list.density() << 30,
                ATLAS_GENERATION.get(),
            )
        })
    })
}

/// The ground of the look the desktop is drawn in, as 0xRRGGBB: the page
/// draws its own windows on the same ground.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_theme_ground() -> u32 {
    let [r, g, b] = desktop_layout(&shell::shell_config())
        .map_or(shell::ShellThemeV1::MIDNIGHT, |layout| layout.theme)
        .ground;
    u32::from_be_bytes([0, r, g, b])
}

/// What the text of the look was written from, the text, and its number.
struct WrittenLook {
    from: Option<(shell::ShellThemeV1, shell::ShellRgbV1)>,
    text: String,
    revision: u32,
}
thread_local! {
    static LOOK: RefCell<WrittenLook> = const {
        RefCell::new(WrittenLook { from: None, text: String::new(), revision: 0 })
    };
}

/// Writes out the look the desktop is drawn in, one `name value` a line with
/// the names and values of the settings file, and returns its number: a new
/// one only when the look changed. The page's own windows are drawn from
/// these tokens, so that a theme, or one token the user set, reaches them as
/// it reaches the shell. What follows the light is written as the color it
/// has now, never as `auto`.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_look_revision() -> u32 {
    use std::fmt::Write as _;
    let cfg = shell::shell_config();
    let (theme, accent) = desktop_layout(&cfg).map_or((cfg.theme, cfg.accent()), |layout| {
        (layout.theme, layout.accent)
    });
    LOOK.with_borrow_mut(|look| {
        if look.from != Some((theme, accent)) {
            look.from = Some((theme, accent));
            look.revision += 1;
            look.text.clear();
            let _ = writeln!(look.text, "preset {}", theme.preset.name());
            for token in shell::ShellThemeTokenV1::ALL {
                let value = match token.get(&theme) {
                    // The caret follows the accent, the accent the light.
                    shell::ShellThemeValueV1::Auto => shell::ShellThemeValueV1::Color(accent),
                    value => value,
                };
                let _ = writeln!(look.text, "{} {value}", token.name());
            }
        }
        look.revision
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_look_ptr() -> *const u8 {
    LOOK.with_borrow(|look| look.text.as_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_look_len() -> usize {
    LOOK.with_borrow(|look| look.text.len())
}

/// Bits of `flags` in `desktop_frame`.
const FRAME_SAMPLE: u32 = 1;
const FRAME_LIVELY: u32 = 2;
const FRAME_FOCUSED: u32 = 4;
const FRAME_BLANK: u32 = 8;

/// Records the next frame of the desktop as brushes, moving what is on its
/// way (see `browser_frame`). Returns 0 when nothing could be recorded, 1
/// for brushes the page has not shown and 2 when they are those of the
/// frame before. `desktop_frame_wait` then says when to ask again.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_frame(
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
    flags: u32,
) -> u32 {
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg) else {
        return 0;
    };
    let fresh = sampled(
        &cfg, &layout, uptime_ms, clock_s, frame_us, phase, mounted, gate, listener, processes,
        inputs, fps, window,
    );
    browser_frame::advance(
        browser_frame::Ask {
            now_ms: uptime_ms,
            sample: flags & FRAME_SAMPLE != 0,
            lively: cfg.motion && flags & FRAME_LIVELY != 0,
            focused: flags & FRAME_FOCUSED != 0,
            blank: flags & FRAME_BLANK != 0,
        },
        layout,
        fresh,
    ) as u32
}

/// Milliseconds the page may let pass before the next `desktop_frame`:
/// zero while something is on its way.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_frame_wait() -> u32 {
    browser_frame::wait_ms()
}

/// True while the layout or values are on their way.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_frame_moving() -> bool {
    browser_frame::moving()
}

/// Records the desktop without the dots that carry quantities, and keeps
/// the scene that flies each of them into place: the brushes are the ground
/// the grains land on. False, with nothing kept, when motion is off or
/// there is nothing to fly.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_boot_commands(
    uptime_ms: u64,
    clock_s: u64,
    frame_us: u32,
    phase: u32,
    mounted: bool,
    gate: bool,
    listener: bool,
    processes: u32,
    inputs: u8,
    fps: u16,
    window: u32,
) -> bool {
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg).filter(|layout| layout.motion) else {
        return false;
    };
    let snapshot = sampled(
        &cfg, &layout, uptime_ms, clock_s, frame_us, phase, mounted, gate, listener, processes,
        inputs, fps, window,
    );
    let mut dots = Vec::new();
    browser_frame::forget_frame();
    if dots.try_reserve_exact(shell::SHELL_DOT_LIMIT).is_err()
        || !record_desktop(
            &layout,
            &snapshot,
            shell::ShellFrameMotion::REST,
            true,
            Some(&mut dots),
        )
    {
        return false;
    }
    let Some(grains) = shell::boot_grain_scene(
        &layout,
        &shell::ShellBootFrameV1 {
            now_ms: uptime_ms,
            startup: snapshot.startup,
        },
        &dots,
    ) else {
        return false;
    };
    let palette = std::array::from_fn(|i| grains.palette[i / 3][i % 3]);
    BROWSER_BOOT.set(Some(BrowserBootScene {
        base: Vec::new(),
        grains,
        palette,
    }));
    true
}

thread_local! {
    /// The point of the pointer's image last asked for, inside it.
    static CURSOR_HOT: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// One of the desktop's pointer shapes (`art`: its place in
/// `CursorArt::ALL`, as `desktop_cursor_art` names it) as premultiplied
/// RGBA bytes, drawn for a `size` x `size` pixel pointer, for a page that
/// draws the pointer over the presented desktop itself. The image is
/// `desktop_cursor_side` pixels square and points with the pixel
/// `desktop_cursor_hot` gives. Null outside 16 to 64 pixels.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_cursor_image(art: usize, size: usize) -> *const u32 {
    thread_local! { static IMAGE: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) }; }
    let Some(art) = cursor_art::CursorArt::ALL.get(art).copied() else {
        return std::ptr::null();
    };
    if !(16..=64).contains(&size) {
        return std::ptr::null();
    }
    let image = cursor_art::render(
        art,
        size as f32 / cursor_art::UNITS,
        cursor_art::CursorLook::DARK,
    );
    let side = image.w.max(image.h);
    CURSOR_HOT.set(image.hot);
    IMAGE.with_borrow_mut(|out| {
        out.clear();
        out.extend((0..side * side).map(|n| {
            let [b, g, r, a] = image.pixel(n % side, n / side).to_le_bytes();
            u32::from_le_bytes([r, g, b, a])
        }));
        out.as_ptr()
    })
}

/// The side of the image `desktop_cursor_image` last made, in pixels.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_cursor_side(art: usize, size: usize) -> usize {
    let Some(art) = cursor_art::CursorArt::ALL.get(art).copied() else {
        return 0;
    };
    if !(16..=64).contains(&size) {
        return 0;
    }
    let image = cursor_art::render(
        art,
        size as f32 / cursor_art::UNITS,
        cursor_art::CursorLook::DARK,
    );
    image.w.max(image.h)
}

/// The pixel the image `desktop_cursor_image` last made points with, as
/// `x << 16 | y`.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_cursor_hot() -> u32 {
    let (x, y) = CURSOR_HOT.get();
    (x as u32) << 16 | y as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_generation() -> u64 {
    shell::shell_config_generation()
}

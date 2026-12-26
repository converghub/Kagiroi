use bootloader_api::info::{FrameBuffer, FrameBufferInfo, PixelFormat};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight};

use crate::drivers::framebuffer_logger::FB_LOGGER;

const PANEL_MARGIN: usize = 24;
const PANEL_MAX_WIDTH: usize = 560;
const PANEL_HEIGHT: usize = 132;
const PANEL_MIN_WIDTH: usize = 192;
const PANEL_MIN_HEIGHT: usize = 96;

const BG: Rgb = Rgb::new(5, 10, 16);
const PANEL_BG: Rgb = Rgb::new(12, 20, 30);
const BORDER: Rgb = Rgb::new(72, 112, 150);
const TEXT: Rgb = Rgb::new(229, 238, 246);
const MUTED: Rgb = Rgb::new(142, 164, 184);
const ACCENT: Rgb = Rgb::new(68, 174, 255);
const TRACK: Rgb = Rgb::new(31, 44, 58);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootProgressStage {
    KernelEntry,
    CapabilitySeed,
    MemoryMap,
    Heap,
    BootInfo,
    FramebufferLogger,
    Interrupts,
    InputDrivers,
    Syscall,
    Iommu,
    Smp,
    SpawnDisplayOs,
}

impl BootProgressStage {
    pub const ALL: [Self; 12] = [
        Self::KernelEntry,
        Self::CapabilitySeed,
        Self::MemoryMap,
        Self::Heap,
        Self::BootInfo,
        Self::FramebufferLogger,
        Self::Interrupts,
        Self::InputDrivers,
        Self::Syscall,
        Self::Iommu,
        Self::Smp,
        Self::SpawnDisplayOs,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::KernelEntry => 0,
            Self::CapabilitySeed => 1,
            Self::MemoryMap => 2,
            Self::Heap => 3,
            Self::BootInfo => 4,
            Self::FramebufferLogger => 5,
            Self::Interrupts => 6,
            Self::InputDrivers => 7,
            Self::Syscall => 8,
            Self::Iommu => 9,
            Self::Smp => 10,
            Self::SpawnDisplayOs => 11,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::KernelEntry => "kernel entry",
            Self::CapabilitySeed => "capability seed",
            Self::MemoryMap => "memory map",
            Self::Heap => "kernel heap",
            Self::BootInfo => "boot info",
            Self::FramebufferLogger => "framebuffer logger",
            Self::Interrupts => "interrupts enabled",
            Self::InputDrivers => "input drivers",
            Self::Syscall => "syscall gate",
            Self::Iommu => "resource isolation",
            Self::Smp => "cpu multiplexing",
            Self::SpawnDisplayOs => "spawning DisplayOS",
        }
    }

    pub const fn progress_units(self) -> usize {
        self.index() + 1
    }
}

/// Diagnostic-only framebuffer startup feedback.
///
/// This is intentionally not a release proof path. The panel is a human-visible
/// hint before DisplayOS first paint; screenshots, serial text, and this UI must
/// not be promoted to release acceptance.
pub fn draw_direct(framebuffer: &mut FrameBuffer, stage: BootProgressStage) {
    let info = framebuffer.info();
    let Some(layout) = PanelLayout::for_dimensions(info.width, info.height) else {
        return;
    };
    render_panel(framebuffer, info, layout, stage);
}

/// Update the diagnostic panel after the framebuffer logger owns the buffer.
pub fn stage(stage: BootProgressStage) {
    let mut guard = FB_LOGGER.lock();
    if let Some(logger) = guard.as_mut() {
        draw_direct(logger.get_framebuffer_mut(), stage);
    }
}

fn render_panel(
    framebuffer: &mut FrameBuffer,
    info: FrameBufferInfo,
    layout: PanelLayout,
    stage: BootProgressStage,
) {
    fill_rect(framebuffer, info, 0, 0, info.width, info.height, BG);
    fill_rect(
        framebuffer,
        info,
        layout.x,
        layout.y,
        layout.width,
        layout.height,
        PANEL_BG,
    );
    draw_border(framebuffer, info, layout, BORDER);

    let text_x = layout.x + 18;
    draw_text(
        framebuffer,
        info,
        "Kagiroi Boot",
        text_x,
        layout.y + 18,
        TEXT,
    );
    draw_text(
        framebuffer,
        info,
        "diagnostic only - not release proof",
        text_x,
        layout.y + 42,
        MUTED,
    );
    draw_text(
        framebuffer,
        info,
        stage.label(),
        text_x,
        layout.y + 72,
        TEXT,
    );

    let bar_x = text_x;
    let bar_y = layout.y + 102;
    let bar_width = layout.width.saturating_sub(36);
    fill_rect(framebuffer, info, bar_x, bar_y, bar_width, 8, TRACK);
    let filled = bar_width
        .saturating_mul(stage.progress_units())
        .saturating_div(BootProgressStage::ALL.len());
    fill_rect(framebuffer, info, bar_x, bar_y, filled, 8, ACCENT);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PanelLayout {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl PanelLayout {
    const fn for_dimensions(width: usize, height: usize) -> Option<Self> {
        if width < PANEL_MIN_WIDTH || height < PANEL_MIN_HEIGHT {
            return None;
        }
        let margin = if width >= PANEL_MARGIN * 2 && height >= PANEL_MARGIN * 2 {
            PANEL_MARGIN
        } else {
            8
        };
        let available_width = width.saturating_sub(margin * 2);
        let available_height = height.saturating_sub(margin * 2);
        let panel_width = if available_width < PANEL_MAX_WIDTH {
            available_width
        } else {
            PANEL_MAX_WIDTH
        };
        let panel_height = if available_height < PANEL_HEIGHT {
            available_height
        } else {
            PANEL_HEIGHT
        };
        Some(Self {
            x: margin,
            y: margin,
            width: panel_width,
            height: panel_height,
        })
    }
}

#[derive(Clone, Copy)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    fn scaled(self, intensity: u8) -> Self {
        Self {
            r: ((self.r as u16 * intensity as u16) / 255) as u8,
            g: ((self.g as u16 * intensity as u16) / 255) as u8,
            b: ((self.b as u16 * intensity as u16) / 255) as u8,
        }
    }
}

fn draw_border(
    framebuffer: &mut FrameBuffer,
    info: FrameBufferInfo,
    layout: PanelLayout,
    color: Rgb,
) {
    fill_rect(
        framebuffer,
        info,
        layout.x,
        layout.y,
        layout.width,
        1,
        color,
    );
    fill_rect(
        framebuffer,
        info,
        layout.x,
        layout.y + layout.height.saturating_sub(1),
        layout.width,
        1,
        color,
    );
    fill_rect(
        framebuffer,
        info,
        layout.x,
        layout.y,
        1,
        layout.height,
        color,
    );
    fill_rect(
        framebuffer,
        info,
        layout.x + layout.width.saturating_sub(1),
        layout.y,
        1,
        layout.height,
        color,
    );
}

fn draw_text(
    framebuffer: &mut FrameBuffer,
    info: FrameBufferInfo,
    text: &str,
    x: usize,
    y: usize,
    color: Rgb,
) {
    let mut cursor_x = x;
    for ch in text.chars() {
        if let Some(glyph) =
            noto_sans_mono_bitmap::get_raster(ch, FontWeight::Regular, RasterHeight::Size16)
        {
            for (dy, row) in glyph.raster().iter().enumerate() {
                for (dx, intensity) in row.iter().copied().enumerate() {
                    if intensity != 0 {
                        plot_pixel(
                            framebuffer,
                            info,
                            cursor_x + dx,
                            y + dy,
                            color.scaled(intensity),
                        );
                    }
                }
            }
            cursor_x = cursor_x.saturating_add(glyph.width() + 1);
        } else {
            cursor_x = cursor_x.saturating_add(8);
        }
        if cursor_x >= info.width {
            break;
        }
    }
}

fn fill_rect(
    framebuffer: &mut FrameBuffer,
    info: FrameBufferInfo,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    color: Rgb,
) {
    let x_end = x.saturating_add(width).min(info.width);
    let y_end = y.saturating_add(height).min(info.height);
    for py in y..y_end {
        for px in x..x_end {
            plot_pixel(framebuffer, info, px, py, color);
        }
    }
}

fn plot_pixel(
    framebuffer: &mut FrameBuffer,
    info: FrameBufferInfo,
    x: usize,
    y: usize,
    color: Rgb,
) {
    if x >= info.width || y >= info.height {
        return;
    }
    let offset = (y * info.stride + x) * info.bytes_per_pixel;
    let bytes = framebuffer.buffer_mut();
    if offset >= bytes.len() {
        return;
    }
    match info.pixel_format {
        PixelFormat::Rgb => write_rgb(
            bytes,
            offset,
            info.bytes_per_pixel,
            color.r,
            color.g,
            color.b,
        ),
        PixelFormat::Bgr => write_rgb(
            bytes,
            offset,
            info.bytes_per_pixel,
            color.b,
            color.g,
            color.r,
        ),
        PixelFormat::U8 => {
            bytes[offset] = ((color.r as u16 + color.g as u16 + color.b as u16) / 3) as u8;
        }
        _ => {}
    }
}

fn write_rgb(bytes: &mut [u8], offset: usize, bytes_per_pixel: usize, b0: u8, b1: u8, b2: u8) {
    if bytes_per_pixel < 3 || offset.saturating_add(2) >= bytes.len() {
        return;
    }
    bytes[offset] = b0;
    bytes[offset + 1] = b1;
    bytes[offset + 2] = b2;
}

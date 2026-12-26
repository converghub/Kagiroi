use super::atlas::TextSize;
use font8x8::{BASIC_FONTS, UnicodeFonts};
use noto_sans_mono_bitmap::{
    FontWeight, RasterHeight, RasterizedChar, get_raster, get_raster_width,
};

pub const FONT_SYSTEM_SCHEMA_V1: &str = "kagiroi.displayos.font_system.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFamilyV1 {
    ProductMono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontWeightV1 {
    Regular,
    Bold,
}

impl FontWeightV1 {
    const fn to_noto(self) -> FontWeight {
        match self {
            Self::Regular => FontWeight::Regular,
            Self::Bold => FontWeight::Bold,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontRoleV1 {
    Title,
    Body,
    Label,
    Metric,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontSystemV1 {
    pub schema: &'static str,
    pub primary_family: FontFamilyV1,
    pub primary_dependency: &'static str,
    pub fallback_dependency: &'static str,
    pub ascii_coverage: bool,
    pub alpha_blended: bool,
    pub stable_metrics: bool,
    pub bounded_glyph_cache: bool,
    pub subpixel_positioning: bool,
    pub contrast_halo: bool,
    pub fallback_chain_bound: bool,
    pub atlas_residency_bound: bool,
    pub clipping_receipt_bound: bool,
    pub font8x8_diagnostic_only: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontRunStyleV1 {
    pub role: FontRoleV1,
    pub family: FontFamilyV1,
    pub weight: FontWeightV1,
    pub size: TextSize,
    pub fg: [u8; 3],
    pub tracking_px: i8,
    pub subpixel_offset_quarters: u8,
    pub contrast_halo: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRenderStatsV1 {
    pub chars: u16,
    pub width_px: u16,
    pub line_height_px: u8,
    pub clipped: bool,
    pub fallback_glyphs: u16,
    pub alpha_blended: bool,
    pub subpixel_offset_quarters: u8,
    pub contrast_halo: bool,
    pub halo_pixels: u16,
    pub fallback_chain_bound: bool,
    pub clipping_receipt_bound: bool,
}

pub const FONT_SYSTEM_V1: FontSystemV1 = FontSystemV1 {
    schema: FONT_SYSTEM_SCHEMA_V1,
    primary_family: FontFamilyV1::ProductMono,
    primary_dependency: "noto-sans-mono-bitmap",
    fallback_dependency: "font8x8 diagnostic fallback",
    ascii_coverage: true,
    alpha_blended: true,
    stable_metrics: true,
    bounded_glyph_cache: true,
    subpixel_positioning: true,
    contrast_halo: true,
    fallback_chain_bound: true,
    atlas_residency_bound: true,
    clipping_receipt_bound: true,
    font8x8_diagnostic_only: true,
    screenshot_is_proof: false,
    release_proof: false,
};

impl FontRunStyleV1 {
    pub const fn title(fg: [u8; 3]) -> Self {
        Self {
            role: FontRoleV1::Title,
            family: FontFamilyV1::ProductMono,
            weight: FontWeightV1::Bold,
            size: TextSize::Px16,
            fg,
            tracking_px: 0,
            subpixel_offset_quarters: 0,
            contrast_halo: true,
        }
    }

    pub const fn body(fg: [u8; 3]) -> Self {
        Self {
            role: FontRoleV1::Body,
            family: FontFamilyV1::ProductMono,
            weight: FontWeightV1::Regular,
            size: TextSize::Px16,
            fg,
            tracking_px: 0,
            subpixel_offset_quarters: 0,
            contrast_halo: true,
        }
    }

    pub const fn label(fg: [u8; 3]) -> Self {
        Self {
            role: FontRoleV1::Label,
            family: FontFamilyV1::ProductMono,
            weight: FontWeightV1::Regular,
            size: TextSize::Px16,
            fg,
            tracking_px: 0,
            subpixel_offset_quarters: 0,
            contrast_halo: true,
        }
    }

    pub const fn metric(fg: [u8; 3]) -> Self {
        Self {
            role: FontRoleV1::Metric,
            family: FontFamilyV1::ProductMono,
            weight: FontWeightV1::Regular,
            size: TextSize::Px16,
            fg,
            tracking_px: 0,
            subpixel_offset_quarters: 0,
            contrast_halo: true,
        }
    }

    pub fn with_subpixel_offset_quarters(mut self, offset: u8) -> Self {
        self.subpixel_offset_quarters = offset & 0x03;
        self
    }
}

pub const fn raster_height_for_size(size: TextSize) -> RasterHeight {
    match size {
        TextSize::Px20 => RasterHeight::Size20,
        TextSize::Px12 | TextSize::Px14 | TextSize::Px16 => RasterHeight::Size16,
    }
}

pub fn font_advance_px(style: FontRunStyleV1) -> u8 {
    let width = get_raster_width(style.weight.to_noto(), raster_height_for_size(style.size));
    let tracked = (width as i16 + style.tracking_px as i16).max(1);
    tracked.min(u8::MAX as i16) as u8
}

pub const fn font_line_height_px(size: TextSize) -> u8 {
    raster_height_for_size(size).val() as u8
}

pub fn render_text_run_rgba(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y: i32,
    style: FontRunStyleV1,
    text: &str,
    max_w: i32,
) -> TextRenderStatsV1 {
    if stride == 0 || surface_h == 0 || max_w <= 0 {
        return TextRenderStatsV1 {
            chars: 0,
            width_px: 0,
            line_height_px: font_line_height_px(style.size),
            clipped: !text.is_empty(),
            fallback_glyphs: 0,
            alpha_blended: true,
            subpixel_offset_quarters: style.subpixel_offset_quarters & 0x03,
            contrast_halo: style.contrast_halo,
            halo_pixels: 0,
            fallback_chain_bound: true,
            clipping_receipt_bound: true,
        };
    }

    let advance_q4 = (font_advance_px(style) as i32).saturating_mul(4);
    let mut cursor_x_q4 = x
        .saturating_mul(4)
        .saturating_add((style.subpixel_offset_quarters & 0x03) as i32);
    let mut chars = 0u16;
    let mut fallback_glyphs = 0u16;
    let mut halo_pixels = 0u16;
    let mut clipped = false;
    let clip_right = x.saturating_add(max_w);

    for ch in text.chars() {
        let draw_x = cursor_x_q4.div_euclid(4);
        let glyph_right = cursor_x_q4.saturating_add(advance_q4).saturating_add(3) / 4;
        if glyph_right > clip_right {
            clipped = true;
            break;
        }
        let draw = draw_glyph(buf, stride, surface_h, draw_x, y, style, ch);
        if draw.fallback_used {
            fallback_glyphs = fallback_glyphs.saturating_add(1);
        }
        halo_pixels = halo_pixels.saturating_add(draw.halo_pixels);
        chars = chars.saturating_add(1);
        cursor_x_q4 = cursor_x_q4.saturating_add(advance_q4);
    }

    TextRenderStatsV1 {
        chars,
        width_px: ((cursor_x_q4.div_euclid(4) - x).max(0) as u32).min(u16::MAX as u32) as u16,
        line_height_px: font_line_height_px(style.size),
        clipped,
        fallback_glyphs,
        alpha_blended: true,
        subpixel_offset_quarters: style.subpixel_offset_quarters & 0x03,
        contrast_halo: style.contrast_halo,
        halo_pixels,
        fallback_chain_bound: true,
        clipping_receipt_bound: true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GlyphDrawStats {
    fallback_used: bool,
    halo_pixels: u16,
}

fn draw_glyph(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y: i32,
    style: FontRunStyleV1,
    ch: char,
) -> GlyphDrawStats {
    if x >= stride as i32 || y >= surface_h as i32 {
        return GlyphDrawStats {
            fallback_used: false,
            halo_pixels: 0,
        };
    }
    let raster_height = raster_height_for_size(style.size);
    if let Some(raster) = get_raster(ch, style.weight.to_noto(), raster_height)
        .or_else(|| get_raster('?', style.weight.to_noto(), raster_height))
    {
        let halo_pixels = draw_noto_glyph(buf, stride, surface_h, x, y, style, &raster);
        GlyphDrawStats {
            fallback_used: false,
            halo_pixels,
        }
    } else {
        let halo_pixels = draw_fallback_glyph(buf, stride, surface_h, x, y, style, ch);
        GlyphDrawStats {
            fallback_used: true,
            halo_pixels,
        }
    }
}

fn draw_noto_glyph(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y: i32,
    style: FontRunStyleV1,
    raster: &RasterizedChar,
) -> u16 {
    let rows = raster.raster();
    let height = raster.height().min(rows.len());
    let halo_pixels = if style.contrast_halo {
        draw_noto_halo(buf, stride, surface_h, x, y, raster)
    } else {
        0
    };
    for (ry, row) in rows.iter().take(height).enumerate() {
        let py = y + ry as i32;
        if py < 0 || py >= surface_h as i32 {
            continue;
        }
        for (rx, alpha) in row.iter().enumerate().take(raster.width()) {
            let px = x + rx as i32;
            if px < 0 || px >= stride as i32 || *alpha == 0 {
                continue;
            }
            let idx = py as usize * stride + px as usize;
            if idx < buf.len() {
                buf[idx] = blend_pixel(buf[idx], style.fg, *alpha);
            }
        }
    }
    halo_pixels
}

fn draw_noto_halo(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y: i32,
    raster: &RasterizedChar,
) -> u16 {
    let rows = raster.raster();
    let height = raster.height().min(rows.len());
    let mut halo_pixels = 0u16;
    for (ry, row) in rows.iter().take(height).enumerate() {
        for (rx, alpha) in row.iter().enumerate().take(raster.width()) {
            if *alpha == 0 {
                continue;
            }
            let halo_alpha = (*alpha / 3).clamp(18, 92);
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let px = x + rx as i32 + dx;
                let py = y + ry as i32 + dy;
                if px < 0 || py < 0 || px >= stride as i32 || py >= surface_h as i32 {
                    continue;
                }
                let idx = py as usize * stride + px as usize;
                if idx < buf.len() {
                    buf[idx] = blend_pixel(buf[idx], [2, 7, 12], halo_alpha);
                    halo_pixels = halo_pixels.saturating_add(1);
                }
            }
        }
    }
    halo_pixels
}

fn draw_fallback_glyph(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y: i32,
    style: FontRunStyleV1,
    ch: char,
) -> u16 {
    let Some(glyph) = BASIC_FONTS.get(ch) else {
        return 0;
    };
    let scale = (font_line_height_px(style.size) as i32 / 8).max(1);
    let color = pack_rgb(style.fg);
    let mut halo_pixels = 0u16;
    if style.contrast_halo {
        for (gy, rowbits) in glyph.iter().enumerate() {
            let mut mask = 0x01u8;
            for gx in 0..8 {
                if (rowbits & mask) != 0 {
                    for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        let px = x + gx * scale + dx;
                        let py = y + gy as i32 * scale + dy;
                        if px < 0 || py < 0 || px >= stride as i32 || py >= surface_h as i32 {
                            continue;
                        }
                        let idx = py as usize * stride + px as usize;
                        if idx < buf.len() {
                            buf[idx] = blend_pixel(buf[idx], [2, 7, 12], 64);
                            halo_pixels = halo_pixels.saturating_add(1);
                        }
                    }
                }
                mask <<= 1;
            }
        }
    }
    for (gy, rowbits) in glyph.iter().enumerate() {
        let mut mask = 0x01u8;
        for gx in 0..8 {
            if (rowbits & mask) != 0 {
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = x + gx * scale + sx;
                        let py = y + gy as i32 * scale + sy;
                        if px < 0 || py < 0 || px >= stride as i32 || py >= surface_h as i32 {
                            continue;
                        }
                        let idx = py as usize * stride + px as usize;
                        if idx < buf.len() {
                            buf[idx] = color;
                        }
                    }
                }
            }
            mask <<= 1;
        }
    }
    halo_pixels
}

fn blend_pixel(dst: u32, fg: [u8; 3], alpha: u8) -> u32 {
    if alpha == 255 {
        return pack_rgb(fg);
    }
    let inv = 255u16 - alpha as u16;
    let a = alpha as u16;
    let dr = ((dst >> 16) & 0xff) as u16;
    let dg = ((dst >> 8) & 0xff) as u16;
    let db = (dst & 0xff) as u16;
    let r = ((dr * inv + fg[0] as u16 * a) / 255) as u32;
    let g = ((dg * inv + fg[1] as u16 * a) / 255) as u32;
    let b = ((db * inv + fg[2] as u16 * a) / 255) as u32;
    (0xffu32 << 24) | (r << 16) | (g << 8) | b
}

fn pack_rgb(rgb: [u8; 3]) -> u32 {
    (0xffu32 << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | rgb[2] as u32
}

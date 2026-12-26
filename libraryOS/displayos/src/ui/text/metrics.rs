use super::atlas::TextSize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphMetricsV1 {
    pub size: TextSize,
    pub advance_px: u8,
    pub line_height_px: u8,
    pub digit_advance_px: u8,
    pub icon_box_px: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRunMetricsV1 {
    pub size: TextSize,
    pub chars: u16,
    pub width_px: u16,
    pub line_height_px: u8,
    pub tabular_digits: bool,
}

pub const fn metrics_for_size(size: TextSize) -> GlyphMetricsV1 {
    GlyphMetricsV1 {
        size,
        advance_px: size.advance_px(),
        line_height_px: size.line_height_px(),
        digit_advance_px: size.advance_px(),
        icon_box_px: size.icon_box_px(),
    }
}

pub fn measure_ascii_run(text: &str, size: TextSize) -> TextRunMetricsV1 {
    let metrics = metrics_for_size(size);
    let mut chars = 0u16;
    for b in text.bytes() {
        if b.is_ascii() {
            chars = chars.saturating_add(1);
        }
    }
    TextRunMetricsV1 {
        size,
        chars,
        width_px: chars.saturating_mul(metrics.advance_px as u16),
        line_height_px: metrics.line_height_px,
        tabular_digits: false,
    }
}

pub fn measure_tabular_digits(text: &str, size: TextSize) -> TextRunMetricsV1 {
    let metrics = metrics_for_size(size);
    let mut chars = 0u16;
    for b in text.bytes() {
        if b.is_ascii_digit() {
            chars = chars.saturating_add(1);
        }
    }
    TextRunMetricsV1 {
        size,
        chars,
        width_px: chars.saturating_mul(metrics.digit_advance_px as u16),
        line_height_px: metrics.line_height_px,
        tabular_digits: true,
    }
}

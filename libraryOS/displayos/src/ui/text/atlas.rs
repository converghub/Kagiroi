use super::icons::PROOF_ICON_COUNT;

pub const DAWN2_GLYPH_ATLAS_RECEIPT_SCHEMA: &str = "kagiroi.displayos.glyph_atlas_receipt.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSize {
    Px12,
    Px14,
    Px16,
    Px20,
}

impl TextSize {
    pub const fn advance_px(self) -> u8 {
        match self {
            Self::Px12 => 8,
            Self::Px14 => 8,
            Self::Px16 => 9,
            Self::Px20 => 11,
        }
    }

    pub const fn line_height_px(self) -> u8 {
        match self {
            Self::Px12 => 12,
            Self::Px14 => 14,
            Self::Px16 => 16,
            Self::Px20 => 20,
        }
    }

    pub const fn icon_box_px(self) -> u8 {
        match self {
            Self::Px12 | Self::Px14 => 8,
            Self::Px16 => 10,
            Self::Px20 => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphAtlasV1 {
    pub schema: &'static str,
    pub ascii_start: u8,
    pub ascii_end: u8,
    pub size_count: u8,
    pub sizes: [TextSize; 4],
    pub tabular_digits: bool,
    pub proof_icon_count: u8,
    pub no_heap_required: bool,
    pub external_font_dependency: &'static str,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphAtlasInputV1 {
    pub ascii_coverage: bool,
    pub tabular_digits: bool,
    pub proof_icons: bool,
    pub stable_metrics: bool,
    pub no_heap_required: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphAtlasReceiptV1 {
    pub schema: &'static str,
    pub ascii_coverage: bool,
    pub size_count: u8,
    pub tabular_digits: bool,
    pub proof_icon_count: u8,
    pub stable_metrics: bool,
    pub no_heap_required: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub const GLYPH_ATLAS_V1: GlyphAtlasV1 = GlyphAtlasV1 {
    schema: DAWN2_GLYPH_ATLAS_RECEIPT_SCHEMA,
    ascii_start: 0x20,
    ascii_end: 0x7e,
    size_count: 4,
    sizes: [
        TextSize::Px12,
        TextSize::Px14,
        TextSize::Px16,
        TextSize::Px20,
    ],
    tabular_digits: true,
    proof_icon_count: PROOF_ICON_COUNT,
    no_heap_required: true,
    external_font_dependency: "font8x8+noto-sans-mono-bitmap",
    screenshot_is_proof: false,
    release_proof: false,
};

pub fn dawn2_glyph_atlas_receipt(input: GlyphAtlasInputV1) -> GlyphAtlasReceiptV1 {
    let accepted = input.ascii_coverage
        && input.tabular_digits
        && input.proof_icons
        && input.stable_metrics
        && input.no_heap_required
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !input.ascii_coverage {
        "GLYPH_ATLAS_ASCII_COVERAGE_MISSING"
    } else if !input.tabular_digits {
        "GLYPH_ATLAS_TABULAR_DIGITS_MISSING"
    } else if !input.proof_icons {
        "GLYPH_ATLAS_PROOF_ICONS_MISSING"
    } else if !input.stable_metrics {
        "GLYPH_ATLAS_METRICS_UNSTABLE"
    } else if !input.no_heap_required {
        "GLYPH_ATLAS_HEAP_REQUIRED"
    } else if input.screenshot_only_claim {
        "GLYPH_ATLAS_SCREENSHOT_ONLY"
    } else {
        "GLYPH_ATLAS_RELEASE_PROOF_OVERCLAIM"
    };
    GlyphAtlasReceiptV1 {
        schema: DAWN2_GLYPH_ATLAS_RECEIPT_SCHEMA,
        ascii_coverage: input.ascii_coverage,
        size_count: GLYPH_ATLAS_V1.size_count,
        tabular_digits: input.tabular_digits,
        proof_icon_count: if input.proof_icons {
            PROOF_ICON_COUNT
        } else {
            0
        },
        stable_metrics: input.stable_metrics,
        no_heap_required: input.no_heap_required,
        screenshot_is_proof: false,
        release_proof: input.release_proof,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

#![allow(dead_code)]

pub mod atlas;
pub mod font_system;
pub mod icons;
pub mod metrics;
pub mod run;
pub mod vector;

#[allow(unused_imports)]
pub use atlas::{
    DAWN2_GLYPH_ATLAS_RECEIPT_SCHEMA, GLYPH_ATLAS_V1, GlyphAtlasInputV1, GlyphAtlasReceiptV1,
    GlyphAtlasV1, TextSize, dawn2_glyph_atlas_receipt,
};
#[allow(unused_imports)]
pub use font_system::{
    FONT_SYSTEM_SCHEMA_V1, FONT_SYSTEM_V1, FontFamilyV1, FontRoleV1, FontRunStyleV1, FontSystemV1,
    FontWeightV1, TextRenderStatsV1, font_advance_px, font_line_height_px, render_text_run_rgba,
};
pub use icons::{ProofIconKind, ProofIconV1, proof_icon};
#[allow(unused_imports)]
pub use metrics::{
    GlyphMetricsV1, TextRunMetricsV1, measure_ascii_run, measure_tabular_digits, metrics_for_size,
};
#[allow(unused_imports)]
pub use run::{TextRunInputV1, TextRunReceiptV1, text_run_receipt};

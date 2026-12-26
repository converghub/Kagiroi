#![allow(dead_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnColorTokensV3 {
    pub bg0: [u8; 3],
    pub bg1: [u8; 3],
    pub bar_bg: [u8; 3],
    pub bar_text: [u8; 3],
    pub bar_accent: [u8; 3],
    pub panel_bg: [u8; 3],
    pub panel_border: [u8; 3],
    pub panel_title: [u8; 3],
    pub panel_text: [u8; 3],
    pub panel_muted: [u8; 3],
    pub dock_bg: [u8; 3],
    pub dock_border: [u8; 3],
    pub window_bg: [u8; 3],
    pub window_title_fg_focus: [u8; 3],
    pub window_shadow_2: [u8; 3],
    pub accent: [u8; 3],
    pub dawn_grid: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnSpacingTokensV1 {
    pub product_margin_px: i32,
    pub diagnostic_top_h_px: i32,
    pub diagnostic_top_h_compact_px: i32,
    pub panel_inset_px: i32,
    pub panel_radius_px: i32,
    pub status_chip_h_px: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductDiagnosticSurfacePolicyV1 {
    pub product_surface_default: bool,
    pub diagnostic_surface_default_visible: bool,
    pub diagnostic_surface_developer_only: bool,
    pub framebuffer_hud_developer_only: bool,
    pub phase_hud_developer_only: bool,
    pub diagnostic_surface_can_be_enabled_by_env: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualQaPolicyV1 {
    pub reject_default_diagnostic_hud: bool,
    pub reject_nested_window_chrome: bool,
    pub reject_demo_terminal_on_product_surface: bool,
    pub reject_sidebar_dock_on_initial_dawn_surface: bool,
    pub reject_screenshot_only_acceptance: bool,
    pub require_2d_and_3d_framebuffer_review: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnDesignSystemV1 {
    pub schema: &'static str,
    pub color_tokens: DawnColorTokensV3,
    pub spacing_tokens: DawnSpacingTokensV1,
    pub surface_policy: ProductDiagnosticSurfacePolicyV1,
    pub visual_qa: VisualQaPolicyV1,
}

pub const DAWN_COLOR_TOKENS_V3: DawnColorTokensV3 = DawnColorTokensV3 {
    bg0: [0x08, 0x0C, 0x0E],
    bg1: [0x19, 0x22, 0x1E],
    bar_bg: [0x0E, 0x11, 0x12],
    bar_text: [0xEA, 0xF1, 0xED],
    bar_accent: [0x4A, 0xD7, 0xB8],
    panel_bg: [0x12, 0x17, 0x16],
    panel_border: [0x2D, 0x38, 0x35],
    panel_title: [0xEC, 0xF1, 0xEA],
    panel_text: [0xD4, 0xDD, 0xD8],
    panel_muted: [0x91, 0x9D, 0x99],
    dock_bg: [0x0F, 0x12, 0x13],
    dock_border: [0x35, 0x48, 0x43],
    window_bg: [0x14, 0x17, 0x18],
    window_title_fg_focus: [0xF4, 0xF7, 0xF3],
    window_shadow_2: [0x08, 0x0B, 0x0C],
    accent: [0x4A, 0xD7, 0xB8],
    dawn_grid: [0x12, 0x22, 0x30],
};

pub const DAWN_SPACING_TOKENS_V1: DawnSpacingTokensV1 = DawnSpacingTokensV1 {
    product_margin_px: 12,
    diagnostic_top_h_px: 28,
    diagnostic_top_h_compact_px: 24,
    panel_inset_px: 10,
    panel_radius_px: 6,
    status_chip_h_px: 18,
};

pub const PRODUCT_DIAGNOSTIC_SURFACE_POLICY_V1: ProductDiagnosticSurfacePolicyV1 =
    ProductDiagnosticSurfacePolicyV1 {
        product_surface_default: true,
        diagnostic_surface_default_visible: false,
        diagnostic_surface_developer_only: true,
        framebuffer_hud_developer_only: true,
        phase_hud_developer_only: true,
        diagnostic_surface_can_be_enabled_by_env: true,
    };

pub const VISUAL_QA_POLICY_V1: VisualQaPolicyV1 = VisualQaPolicyV1 {
    reject_default_diagnostic_hud: true,
    reject_nested_window_chrome: true,
    reject_demo_terminal_on_product_surface: true,
    reject_sidebar_dock_on_initial_dawn_surface: true,
    reject_screenshot_only_acceptance: true,
    require_2d_and_3d_framebuffer_review: true,
};

pub const DAWN_DESIGN_SYSTEM_V1: DawnDesignSystemV1 = DawnDesignSystemV1 {
    schema: "kagiroi.displayos.dawn_design_system.v1",
    color_tokens: DAWN_COLOR_TOKENS_V3,
    spacing_tokens: DAWN_SPACING_TOKENS_V1,
    surface_policy: PRODUCT_DIAGNOSTIC_SURFACE_POLICY_V1,
    visual_qa: VISUAL_QA_POLICY_V1,
};

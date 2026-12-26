#![allow(dead_code)]

use abi::gsp_v1::{GspV1ColorSpace, GspV1HdrEotf};

use super::scene3d::{Scene3dMode, selected_scene_mode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpaceMode {
    Srgb,
    DisplayP3,
    Bt2020,
}

impl ColorSpaceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::DisplayP3 => "display_p3",
            Self::Bt2020 => "bt2020",
        }
    }

    pub const fn to_gsp(self) -> u32 {
        match self {
            Self::Srgb => GspV1ColorSpace::Srgb as u32,
            Self::DisplayP3 => GspV1ColorSpace::DisplayP3 as u32,
            Self::Bt2020 => GspV1ColorSpace::Bt2020 as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrMode {
    Sdr,
    Pq,
    Hlg,
}

impl HdrMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sdr => "sdr",
            Self::Pq => "pq",
            Self::Hlg => "hlg",
        }
    }

    pub const fn to_gsp(self) -> u32 {
        match self {
            Self::Sdr => GspV1HdrEotf::Sdr as u32,
            Self::Pq => GspV1HdrEotf::Pq as u32,
            Self::Hlg => GspV1HdrEotf::Hlg as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectMode {
    Off,
    Low,
    High,
}

impl EffectMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuPipelineConfig {
    pub colorspace: ColorSpaceMode,
    pub hdr: HdrMode,
    pub effects: EffectMode,
    pub scene3d: Scene3dMode,
    pub native_ui: bool,
}

impl GpuPipelineConfig {}

pub const PASS_COMPOSE: u32 = 1 << 0;
pub const PASS_COLOR_MANAGED: u32 = 1 << 1;
pub const PASS_GPU_EFFECTS: u32 = 1 << 2;
pub const PASS_SCENE3D: u32 = 1 << 3;
pub const PASS_SCENE3D_NATIVE_UI: u32 = 1 << 4;
pub const PASS_DIRECT_SCANOUT: u32 = 1 << 5;
pub const PASS_FORCE_FULL: u32 = 1 << 6;

fn selected_colorspace() -> ColorSpaceMode {
    let Some(raw) = option_env!("KAGIROI_UI_COLORSPACE") else {
        return ColorSpaceMode::Srgb;
    };
    match raw.trim() {
        "display_p3" | "p3" | "DisplayP3" | "DISPLAY_P3" => ColorSpaceMode::DisplayP3,
        "bt2020" | "bt-2020" | "BT2020" | "BT_2020" => ColorSpaceMode::Bt2020,
        _ => ColorSpaceMode::Srgb,
    }
}

fn selected_hdr_mode() -> HdrMode {
    let Some(raw) = option_env!("KAGIROI_UI_HDR") else {
        return HdrMode::Sdr;
    };
    match raw.trim() {
        "pq" | "PQ" => HdrMode::Pq,
        "hlg" | "HLG" => HdrMode::Hlg,
        _ => HdrMode::Sdr,
    }
}

fn selected_effect_mode() -> EffectMode {
    let Some(raw) = option_env!("KAGIROI_UI_EFFECTS") else {
        return EffectMode::Low;
    };
    match raw.trim() {
        "off" | "0" => EffectMode::Off,
        "high" | "2" => EffectMode::High,
        _ => EffectMode::Low,
    }
}

fn selected_native_ui() -> bool {
    match option_env!("KAGIROI_UI_SCENE3D_NATIVE_UI") {
        Some(raw) => !matches!(raw.trim(), "0" | "off" | "false"),
        None => true,
    }
}

pub fn active_config() -> GpuPipelineConfig {
    GpuPipelineConfig {
        colorspace: selected_colorspace(),
        hdr: selected_hdr_mode(),
        effects: selected_effect_mode(),
        scene3d: selected_scene_mode(),
        native_ui: selected_native_ui(),
    }
}

pub fn effect_inflate_px(mode: EffectMode) -> i32 {
    match mode {
        EffectMode::Off => 0,
        EffectMode::Low => 6,
        EffectMode::High => 14,
    }
}

pub fn pass_mask(cfg: GpuPipelineConfig, direct_scanout: bool, force_full: bool) -> u32 {
    let mut mask = PASS_COMPOSE;
    if cfg.colorspace != ColorSpaceMode::Srgb || cfg.hdr != HdrMode::Sdr {
        mask |= PASS_COLOR_MANAGED;
    }
    if cfg.effects.is_enabled() {
        mask |= PASS_GPU_EFFECTS;
    }
    if cfg.scene3d.is_active() {
        mask |= PASS_SCENE3D;
    }
    if cfg.scene3d.is_active() && cfg.native_ui {
        mask |= PASS_SCENE3D_NATIVE_UI;
    }
    if direct_scanout {
        mask |= PASS_DIRECT_SCANOUT;
    }
    if force_full {
        mask |= PASS_FORCE_FULL;
    }
    mask
}

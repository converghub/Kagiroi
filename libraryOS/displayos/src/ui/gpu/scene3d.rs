#![allow(dead_code)]

use crate::ui::window;
use core::sync::atomic::{AtomicU8, Ordering};

pub const CYBERSPACE_RENDERER_SCHEMA_V1: &str = "kagiroi.displayos.cyberspace_renderer.v1";
const SCENE3D_MODE_COMPILE_DEFAULT: u8 = u8::MAX;
static SCENE3D_RUNTIME_MODE: AtomicU8 = AtomicU8::new(SCENE3D_MODE_COMPILE_DEFAULT);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene3dMode {
    Off,
    Stack,
    Carousel,
    Cyberspace,
}

impl Scene3dMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Stack => "stack",
            Self::Carousel => "carousel",
            Self::Cyberspace => "cyberspace",
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    const fn encode(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Stack => 1,
            Self::Carousel => 2,
            Self::Cyberspace => 3,
        }
    }

    const fn decode(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Stack),
            2 => Some(Self::Carousel),
            3 => Some(Self::Cyberspace),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ProjectedWindowRect {
    pub rect: window::Rect,
    pub layer_z: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CyberspaceRendererInputV1 {
    pub mode: Scene3dMode,
    pub camera_bound: bool,
    pub depth_sort_bound: bool,
    pub shared_material_tokens: bool,
    pub window_node_binding: bool,
    pub causal_edge_binding: bool,
    pub bounded_projection: bool,
    pub cpu_fallback_bound: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CyberspaceRendererReceiptV1 {
    pub schema: &'static str,
    pub mode: &'static str,
    pub camera_model: &'static str,
    pub depth_sort_bound: bool,
    pub shared_material_tokens: bool,
    pub window_node_binding: bool,
    pub causal_edge_binding: bool,
    pub bounded_projection: bool,
    pub cpu_fallback_bound: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

fn compile_time_scene_mode() -> Scene3dMode {
    let Some(raw) = option_env!("KAGIROI_UI_SCENE3D") else {
        return Scene3dMode::Off;
    };
    parse_scene_mode(raw).unwrap_or(Scene3dMode::Off)
}

pub fn selected_scene_mode() -> Scene3dMode {
    let runtime = SCENE3D_RUNTIME_MODE.load(Ordering::Acquire);
    Scene3dMode::decode(runtime).unwrap_or_else(compile_time_scene_mode)
}

pub fn set_scene_mode(mode: Scene3dMode) {
    SCENE3D_RUNTIME_MODE.store(mode.encode(), Ordering::Release);
}

pub fn clear_scene_mode_override() {
    SCENE3D_RUNTIME_MODE.store(SCENE3D_MODE_COMPILE_DEFAULT, Ordering::Release);
}

pub fn scene_mode_override_active() -> bool {
    SCENE3D_RUNTIME_MODE.load(Ordering::Acquire) != SCENE3D_MODE_COMPILE_DEFAULT
}

pub fn cycle_scene_mode() -> Scene3dMode {
    let next = match selected_scene_mode() {
        Scene3dMode::Off => Scene3dMode::Stack,
        Scene3dMode::Stack => Scene3dMode::Carousel,
        Scene3dMode::Carousel => Scene3dMode::Cyberspace,
        Scene3dMode::Cyberspace => Scene3dMode::Off,
    };
    set_scene_mode(next);
    next
}

pub fn parse_scene_mode(raw: &str) -> Option<Scene3dMode> {
    match raw.trim() {
        "off" | "0" | "OFF" => Some(Scene3dMode::Off),
        "stack" | "STACK" => Some(Scene3dMode::Stack),
        "carousel" | "CAROUSEL" | "orbit" => Some(Scene3dMode::Carousel),
        "cyberspace" | "CYBERSPACE" | "space" | "SPACE" | "3d" => Some(Scene3dMode::Cyberspace),
        _ => None,
    }
}

pub fn cyberspace_renderer_receipt(
    input: CyberspaceRendererInputV1,
) -> CyberspaceRendererReceiptV1 {
    let accepted = matches!(input.mode, Scene3dMode::Cyberspace)
        && input.camera_bound
        && input.depth_sort_bound
        && input.shared_material_tokens
        && input.window_node_binding
        && input.causal_edge_binding
        && input.bounded_projection
        && input.cpu_fallback_bound
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !matches!(input.mode, Scene3dMode::Cyberspace) {
        "CYBERSPACE_RENDERER_MODE_NOT_SELECTED"
    } else if !input.camera_bound {
        "CYBERSPACE_RENDERER_CAMERA_UNBOUND"
    } else if !input.depth_sort_bound {
        "CYBERSPACE_RENDERER_DEPTH_SORT_UNBOUND"
    } else if !input.shared_material_tokens {
        "CYBERSPACE_RENDERER_MATERIAL_TOKENS_UNBOUND"
    } else if !input.window_node_binding {
        "CYBERSPACE_RENDERER_WINDOW_NODE_UNBOUND"
    } else if !input.causal_edge_binding {
        "CYBERSPACE_RENDERER_CAUSAL_EDGE_UNBOUND"
    } else if !input.bounded_projection {
        "CYBERSPACE_RENDERER_PROJECTION_UNBOUNDED"
    } else if !input.cpu_fallback_bound {
        "CYBERSPACE_RENDERER_CPU_FALLBACK_UNBOUND"
    } else if input.screenshot_only_claim {
        "CYBERSPACE_RENDERER_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "CYBERSPACE_RENDERER_RELEASE_PROOF_OVERCLAIM"
    } else {
        "CYBERSPACE_RENDERER_INVALID"
    };
    CyberspaceRendererReceiptV1 {
        schema: CYBERSPACE_RENDERER_SCHEMA_V1,
        mode: input.mode.as_str(),
        camera_model: "bounded_orbit_camera",
        depth_sort_bound: input.depth_sort_bound,
        shared_material_tokens: input.shared_material_tokens,
        window_node_binding: input.window_node_binding,
        causal_edge_binding: input.causal_edge_binding,
        bounded_projection: input.bounded_projection,
        cpu_fallback_bound: input.cpu_fallback_bound,
        screenshot_is_proof: false,
        release_proof: false,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn cyberspace_renderer_receipt_from_mode(mode: Scene3dMode) -> CyberspaceRendererReceiptV1 {
    cyberspace_renderer_receipt(CyberspaceRendererInputV1 {
        mode,
        camera_bound: true,
        depth_sort_bound: true,
        shared_material_tokens: true,
        window_node_binding: true,
        causal_edge_binding: true,
        bounded_projection: true,
        cpu_fallback_bound: true,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

fn clamp_rect(mut r: window::Rect, fbw: i32, max_y: i32) -> window::Rect {
    if r.x < 0 {
        r.x = 0;
    }
    if r.y < 0 {
        r.y = 0;
    }
    if r.x >= fbw {
        r.x = fbw.saturating_sub(1);
    }
    if r.y >= max_y {
        r.y = max_y.saturating_sub(1);
    }
    let max_w = (fbw - r.x).max(1);
    let max_h = (max_y - r.y).max(1);
    if r.w > max_w {
        r.w = max_w;
    }
    if r.h > max_h {
        r.h = max_h;
    }
    r
}

/// The most parts `uncovered` hands back.
pub const UNCOVERED_MAX: usize = 32;

/// The parts of `clip` that none of `above` covers, written to the start of
/// `out`. `None` when they are more than `out` holds. What is drawn for a
/// window after the layers are composed (its frame) is drawn only there, so
/// that it does not show through the windows above it.
pub fn uncovered(
    clip: window::Rect,
    above: &[window::Rect],
    out: &mut [window::Rect; UNCOVERED_MAX],
) -> Option<usize> {
    let empty = |r: window::Rect| r.w <= 0 || r.h <= 0;
    if empty(clip) {
        return Some(0);
    }
    out[0] = clip;
    let mut len = 1usize;
    for cover in above.iter().copied().filter(|cover| !empty(*cover)) {
        let mut next = [clip; UNCOVERED_MAX];
        let mut kept = 0usize;
        for part in out.iter().take(len).copied() {
            let (x0, y0) = (part.x.max(cover.x), part.y.max(cover.y));
            let x1 = (part.x + part.w).min(cover.x + cover.w);
            let y1 = (part.y + part.h).min(cover.y + cover.h);
            // What is left of `part`: all of it, or the strips above, below,
            // left and right of where `cover` lies on it.
            let strips = if x0 >= x1 || y0 >= y1 {
                [
                    part,
                    window::Rect { w: 0, ..part },
                    window::Rect { w: 0, ..part },
                    window::Rect { w: 0, ..part },
                ]
            } else {
                [
                    window::Rect {
                        h: y0 - part.y,
                        ..part
                    },
                    window::Rect {
                        y: y1,
                        h: part.y + part.h - y1,
                        ..part
                    },
                    window::Rect {
                        y: y0,
                        w: x0 - part.x,
                        h: y1 - y0,
                        ..part
                    },
                    window::Rect {
                        x: x1,
                        y: y0,
                        w: part.x + part.w - x1,
                        h: y1 - y0,
                    },
                ]
            };
            for strip in strips.into_iter().filter(|strip| !empty(*strip)) {
                if kept == UNCOVERED_MAX {
                    return None;
                }
                next[kept] = strip;
                kept += 1;
            }
        }
        *out = next;
        len = kept;
    }
    Some(len)
}

/// Where a window is drawn and on which layer. `desktop` is the window the
/// others lie on: whoever has the keyboard, it is the lowest layer, so that
/// giving it the keyboard never covers the windows above it.
pub fn project_window_rect(
    base: window::Rect,
    depth_rank: i32,
    focus_delta: i32,
    focused: bool,
    desktop: bool,
    fbw: i32,
    max_y: i32,
    mode: Scene3dMode,
) -> ProjectedWindowRect {
    let mut out = base;
    let mut layer_z = 2048u32;
    match mode {
        Scene3dMode::Off => {
            layer_z = layer_z.saturating_sub((depth_rank.max(0) as u32) * 8);
            if focused {
                layer_z = layer_z.saturating_add(1024);
            }
        }
        Scene3dMode::Stack => {
            let d = depth_rank.max(0);
            out.x = out.x.saturating_add(d.saturating_mul(12));
            out.y = out.y.saturating_add(d.saturating_mul(9));
            if focused {
                out.y = out.y.saturating_sub(6);
            }
            layer_z = 4096u32.saturating_sub((d as u32).saturating_mul(64));
            if focused {
                layer_z = layer_z.saturating_add(1024);
            }
        }
        Scene3dMode::Carousel => {
            let rel = focus_delta.clamp(-4, 4);
            out.x = out.x.saturating_add(rel.saturating_mul(56));
            out.y = out
                .y
                .saturating_add((rel.abs()).saturating_mul(18))
                .saturating_add(depth_rank.max(0).saturating_mul(4));
            if focused {
                out.y = out.y.saturating_sub(10);
            }
            layer_z = 4096u32
                .saturating_sub(rel.unsigned_abs().saturating_mul(160))
                .saturating_sub((depth_rank.max(0) as u32).saturating_mul(16));
            if focused {
                layer_z = layer_z.saturating_add(1400);
            }
        }
        Scene3dMode::Cyberspace => {
            let rel = focus_delta.clamp(-4, 4);
            let d = depth_rank.max(0).min(6);
            out.x = out
                .x
                .saturating_add(rel.saturating_mul(72))
                .saturating_add(d.saturating_mul(10));
            out.y = out
                .y
                .saturating_add(rel.abs().saturating_mul(22))
                .saturating_add(d.saturating_mul(10));
            if focused {
                out.y = out.y.saturating_sub(14);
                out.w = out.w.saturating_add((out.w / 18).max(4));
                out.h = out.h.saturating_add((out.h / 22).max(4));
            } else {
                out.w = (out.w.saturating_mul(9) / 10).max(80);
                out.h = (out.h.saturating_mul(9) / 10).max(60);
            }
            layer_z = 8192u32
                .saturating_sub(rel.unsigned_abs().saturating_mul(220))
                .saturating_sub((d as u32).saturating_mul(96));
            if focused {
                layer_z = layer_z.saturating_add(1800);
            }
        }
    }
    // Only the 3D projections move windows, so only they need pulling back on
    // screen. An unprojected rect is kept verbatim: full-bleed surfaces park
    // their chrome at negative coordinates, and clamping them would shove the
    // client area down by a title bar. Client clipping happens downstream.
    if mode != Scene3dMode::Off {
        out = clamp_rect(out, fbw.max(1), max_y.max(1));
    }
    if desktop {
        layer_z = 0;
    }
    ProjectedWindowRect { rect: out, layer_z }
}

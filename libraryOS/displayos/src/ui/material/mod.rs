#![allow(dead_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialRole {
    DeepSpace,
    Glass,
    Hologram,
    Neon,
    Proof,
    Warning,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaterialPrimitive {
    pub role: MaterialRole,
    pub name: &'static str,
    pub surface: [u8; 3],
    pub surface_alt: [u8; 3],
    pub border: [u8; 3],
    pub highlight: [u8; 3],
    pub glow: [u8; 3],
    pub text: [u8; 3],
    pub muted: [u8; 3],
    pub alpha: u8,
    pub glow_strength: u8,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

impl MaterialPrimitive {}

pub const DEEP_SPACE: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::DeepSpace,
    name: "deep-space",
    surface: [0x03, 0x07, 0x0D],
    surface_alt: [0x0A, 0x12, 0x1C],
    border: [0x16, 0x28, 0x3A],
    highlight: [0x26, 0x4A, 0x63],
    glow: [0x28, 0x88, 0xA7],
    text: [0xE6, 0xF1, 0xF8],
    muted: [0x82, 0x93, 0xA8],
    alpha: 255,
    glow_strength: 24,
    acceptance_eligible: false,
    release_proof: false,
};

pub const GLASS: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Glass,
    name: "glass",
    surface: [0x0B, 0x15, 0x20],
    surface_alt: [0x13, 0x20, 0x2D],
    border: [0x3B, 0x68, 0x7A],
    highlight: [0xA7, 0xE8, 0xF2],
    glow: [0x5C, 0xD4, 0xE6],
    text: [0xE8, 0xF4, 0xFA],
    muted: [0x8C, 0xA0, 0xB2],
    alpha: 204,
    glow_strength: 36,
    acceptance_eligible: false,
    release_proof: false,
};

pub const HOLOGRAM: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Hologram,
    name: "hologram",
    surface: [0x05, 0x12, 0x18],
    surface_alt: [0x0A, 0x22, 0x2B],
    border: [0x31, 0xD5, 0xE8],
    highlight: [0x77, 0xF2, 0xFF],
    glow: [0x25, 0xB8, 0xD1],
    text: [0xD8, 0xFB, 0xFF],
    muted: [0x7E, 0xB8, 0xC6],
    alpha: 184,
    glow_strength: 52,
    acceptance_eligible: false,
    release_proof: false,
};

pub const NEON_EDGE: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Neon,
    name: "neon-edge",
    surface: [0x09, 0x0E, 0x16],
    surface_alt: [0x13, 0x16, 0x25],
    border: [0xB6, 0x7C, 0xFF],
    highlight: [0xFF, 0xD8, 0x72],
    glow: [0x8B, 0x58, 0xFF],
    text: [0xF2, 0xEC, 0xFF],
    muted: [0xA4, 0x98, 0xBA],
    alpha: 220,
    glow_strength: 64,
    acceptance_eligible: false,
    release_proof: false,
};

pub const PROOF_GREEN: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Proof,
    name: "proof-green",
    surface: [0x08, 0x18, 0x13],
    surface_alt: [0x0F, 0x2A, 0x20],
    border: [0x4F, 0xE0, 0x9A],
    highlight: [0xA5, 0xFF, 0xCC],
    glow: [0x5F, 0xE6, 0x9F],
    text: [0xDC, 0xFF, 0xEC],
    muted: [0x82, 0xB7, 0x9B],
    alpha: 224,
    glow_strength: 48,
    acceptance_eligible: false,
    release_proof: false,
};

pub const WARNING_AMBER: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Warning,
    name: "warning-amber",
    surface: [0x20, 0x16, 0x08],
    surface_alt: [0x34, 0x25, 0x0D],
    border: [0xFF, 0xC4, 0x5A],
    highlight: [0xFF, 0xE0, 0x98],
    glow: [0xF6, 0xA8, 0x32],
    text: [0xFF, 0xEF, 0xC4],
    muted: [0xC6, 0xA4, 0x6A],
    alpha: 230,
    glow_strength: 44,
    acceptance_eligible: false,
    release_proof: false,
};

pub const CRITICAL_RED: MaterialPrimitive = MaterialPrimitive {
    role: MaterialRole::Critical,
    name: "critical-red",
    surface: [0x25, 0x0A, 0x10],
    surface_alt: [0x3A, 0x10, 0x18],
    border: [0xFF, 0x69, 0x6E],
    highlight: [0xFF, 0xB0, 0xB2],
    glow: [0xE8, 0x48, 0x54],
    text: [0xFF, 0xE6, 0xE8],
    muted: [0xC9, 0x82, 0x88],
    alpha: 232,
    glow_strength: 56,
    acceptance_eligible: false,
    release_proof: false,
};

pub const DAWN2_MATERIALS: [MaterialPrimitive; 7] = [
    DEEP_SPACE,
    GLASS,
    HOLOGRAM,
    NEON_EDGE,
    PROOF_GREEN,
    WARNING_AMBER,
    CRITICAL_RED,
];

pub const fn glass_panel() -> MaterialPrimitive {
    GLASS
}

pub const fn hologram_panel() -> MaterialPrimitive {
    HOLOGRAM
}

pub const fn proof_surface() -> MaterialPrimitive {
    PROOF_GREEN
}

pub const fn warning_surface() -> MaterialPrimitive {
    WARNING_AMBER
}

pub const fn deep_space() -> MaterialPrimitive {
    DEEP_SPACE
}

//! The pointer's shapes, drawn from vectors at the size they are shown.
//!
//! Every shape is laid out on a 24-unit square and made of the same few
//! parts (filled polygons, round-capped strokes, dots), so the set shares
//! one stroke weight and one look: an ink, a halo around the ink in the
//! opposite brightness, and a soft shadow below. A shape is drawn once for
//! a size and a look by 4 x 4 supersampling and kept; the software cursor,
//! the GPU's cursor quad and the browser's own pointer all show that image.
//! Pure (alloc and libm only), so host tests include it by path.

extern crate alloc;

use alloc::vec::Vec;

/// What the pointer shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorArt {
    /// Anywhere nothing more particular lies, and over buttons.
    Arrow,
    /// Over text: the terminal's grid and its edit line.
    IBeam,
    /// Over the left or right edge of a frame, or a boundary between
    /// panes side by side.
    ResizeEW,
    /// Over the top or bottom edge of a frame, or a boundary between panes
    /// one above the other.
    ResizeNS,
    /// Over the top-left or bottom-right corner of a frame.
    ResizeNWSE,
    /// Over the top-right or bottom-left corner of a frame.
    ResizeNESW,
    /// Over what can be carried: a tab, a card's header, the scrollbar.
    Grab,
    /// While something is carried.
    Grabbing,
}

impl CursorArt {
    pub const ALL: [CursorArt; 8] = [
        CursorArt::Arrow,
        CursorArt::IBeam,
        CursorArt::ResizeEW,
        CursorArt::ResizeNS,
        CursorArt::ResizeNWSE,
        CursorArt::ResizeNESW,
        CursorArt::Grab,
        CursorArt::Grabbing,
    ];
}

/// The colors of a look: the ink, the halo around it and the accent the
/// grip lights up in while carrying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorLook {
    pub ink: [u8; 3],
    pub halo: [u8; 3],
    pub accent: [u8; 3],
}

impl CursorLook {
    /// A light ink with a dark halo, for a dark ground.
    pub const DARK: CursorLook = CursorLook {
        ink: [0xee, 0xf1, 0xf7],
        halo: [0x0b, 0x0e, 0x14],
        accent: [0xe9, 0xb3, 0x5a],
    };

    /// The look for a ground: on a light one ink and halo trade places.
    pub const fn for_ground(dark_ground: bool, accent: [u8; 3]) -> CursorLook {
        let (ink, halo) = if dark_ground {
            (Self::DARK.ink, Self::DARK.halo)
        } else {
            ([0x16, 0x1a, 0x22], [0xfa, 0xfb, 0xfd])
        };
        CursorLook { ink, halo, accent }
    }
}

/// A shape drawn: `w` x `h` premultiplied pixels, `0xAARRGGBB`, row by row,
/// and the pixel that points (`hot`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub w: usize,
    pub h: usize,
    pub hot: (usize, usize),
    pub px: Vec<u32>,
}

impl CursorImage {
    /// The pixel at (`x`, `y`), transparent outside.
    pub fn pixel(&self, x: usize, y: usize) -> u32 {
        if x < self.w && y < self.h {
            self.px[y * self.w + x]
        } else {
            0
        }
    }
}

/// Units of the square every shape is laid out on.
pub const UNITS: f32 = 24.0;
/// How far the halo reaches beyond the ink, in units.
const HALO: f32 = 1.2;
/// Where the shadow falls below the halo, in units, and how far it spreads.
const SHADOW_DROP: f32 = 0.9;
const SHADOW_SPREAD: f32 = 0.9;
const SHADOW_ALPHA: f32 = 0.32;
const HALO_ALPHA: f32 = 0.92;

#[derive(Clone, Copy)]
enum Paint {
    Ink,
    Accent,
}

#[derive(Clone, Copy)]
enum Part {
    /// A filled polygon.
    Fill(&'static [(f32, f32)]),
    /// A round-capped polyline `width` wide.
    Stroke(&'static [(f32, f32)], f32),
    /// A dot of radius `r`.
    Dot((f32, f32), f32),
}

const ARROW: [(f32, f32); 7] = [
    (3.0, 2.2),
    (3.0, 18.4),
    (7.1, 14.6),
    (9.8, 20.4),
    (12.4, 19.2),
    (9.8, 13.6),
    (15.4, 13.6),
];
/// The arrow at 92%, its tip where it was: while something is carried.
const ARROW_SMALL: [(f32, f32); 7] = [
    (3.0, 2.2),
    (3.0, 17.104),
    (6.772, 13.608),
    (9.256, 18.944),
    (11.648, 17.84),
    (9.256, 12.688),
    (14.408, 12.688),
];
const IBEAM_TOP: [(f32, f32); 7] = [
    (8.5, 4.0),
    (10.6, 4.3),
    (11.6, 5.2),
    (12.0, 6.5),
    (12.4, 5.2),
    (13.4, 4.3),
    (15.5, 4.0),
];
const IBEAM_STEM: [(f32, f32); 2] = [(12.0, 6.5), (12.0, 17.5)];
const IBEAM_BOTTOM: [(f32, f32); 7] = [
    (8.5, 20.0),
    (10.6, 19.7),
    (11.6, 18.8),
    (12.0, 17.5),
    (12.4, 18.8),
    (13.4, 19.7),
    (15.5, 20.0),
];
const IBEAM_BAR: [(f32, f32); 2] = [(10.0, 12.0), (14.0, 12.0)];
/// The two-headed arrow, left to right; the other directions turn it.
const RESIZE_SHAFT: [(f32, f32); 2] = [(6.0, 12.0), (18.0, 12.0)];
const RESIZE_LEFT: [(f32, f32); 3] = [(2.6, 12.0), (6.9, 8.6), (6.9, 15.4)];
const RESIZE_RIGHT: [(f32, f32); 3] = [(21.4, 12.0), (17.1, 8.6), (17.1, 15.4)];
const GRIP: [(f32, f32); 4] = [(16.2, 16.2), (20.4, 16.2), (16.2, 20.4), (20.4, 20.4)];

const ARROW_PARTS: [(Part, Paint); 1] = [(Part::Fill(&ARROW), Paint::Ink)];
const IBEAM_PARTS: [(Part, Paint); 4] = [
    (Part::Stroke(&IBEAM_TOP, 1.5), Paint::Ink),
    (Part::Stroke(&IBEAM_STEM, 1.5), Paint::Ink),
    (Part::Stroke(&IBEAM_BOTTOM, 1.5), Paint::Ink),
    (Part::Stroke(&IBEAM_BAR, 1.5), Paint::Ink),
];
const RESIZE_PARTS: [(Part, Paint); 3] = [
    (Part::Stroke(&RESIZE_SHAFT, 1.8), Paint::Ink),
    (Part::Fill(&RESIZE_LEFT), Paint::Ink),
    (Part::Fill(&RESIZE_RIGHT), Paint::Ink),
];
const GRAB_PARTS: [(Part, Paint); 5] = [
    (Part::Fill(&ARROW), Paint::Ink),
    (Part::Dot(GRIP[0], 1.15), Paint::Ink),
    (Part::Dot(GRIP[1], 1.15), Paint::Ink),
    (Part::Dot(GRIP[2], 1.15), Paint::Ink),
    (Part::Dot(GRIP[3], 1.15), Paint::Ink),
];
const GRABBING_PARTS: [(Part, Paint); 5] = [
    (Part::Fill(&ARROW_SMALL), Paint::Ink),
    (Part::Dot(GRIP[0], 1.45), Paint::Accent),
    (Part::Dot(GRIP[1], 1.45), Paint::Accent),
    (Part::Dot(GRIP[2], 1.45), Paint::Accent),
    (Part::Dot(GRIP[3], 1.45), Paint::Accent),
];

/// The parts of `art`, the turn they are drawn at (radians, about the
/// square's center) and the unit point that points.
fn layout(art: CursorArt) -> (&'static [(Part, Paint)], f32, (f32, f32)) {
    const QUARTER: f32 = core::f32::consts::FRAC_PI_2;
    const EIGHTH: f32 = core::f32::consts::FRAC_PI_4;
    match art {
        CursorArt::Arrow => (&ARROW_PARTS, 0.0, ARROW[0]),
        CursorArt::IBeam => (&IBEAM_PARTS, 0.0, (12.0, 12.0)),
        CursorArt::ResizeEW => (&RESIZE_PARTS, 0.0, (12.0, 12.0)),
        CursorArt::ResizeNS => (&RESIZE_PARTS, QUARTER, (12.0, 12.0)),
        CursorArt::ResizeNWSE => (&RESIZE_PARTS, EIGHTH, (12.0, 12.0)),
        CursorArt::ResizeNESW => (&RESIZE_PARTS, -EIGHTH, (12.0, 12.0)),
        CursorArt::Grab => (&GRAB_PARTS, 0.0, ARROW[0]),
        CursorArt::Grabbing => (&GRABBING_PARTS, 0.0, ARROW[0]),
    }
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (cx, cy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    libm::sqrtf(cx * cx + cy * cy)
}

fn inside(poly: &[(f32, f32)], p: (f32, f32)) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// How far `p` lies outside `part` (0 inside it).
fn outside(part: Part, p: (f32, f32)) -> f32 {
    match part {
        Part::Fill(poly) => {
            if inside(poly, p) {
                0.0
            } else {
                (0..poly.len())
                    .map(|i| segment_distance(p, poly[i], poly[(i + 1) % poly.len()]))
                    .fold(f32::MAX, f32::min)
            }
        }
        Part::Stroke(line, width) => {
            let d = line
                .windows(2)
                .map(|s| segment_distance(p, s[0], s[1]))
                .fold(f32::MAX, f32::min);
            (d - width * 0.5).max(0.0)
        }
        Part::Dot(c, r) => {
            let (dx, dy) = (p.0 - c.0, p.1 - c.1);
            (libm::sqrtf(dx * dx + dy * dy) - r).max(0.0)
        }
    }
}

/// Draws `art` at `scale` device pixels per unit in `look`.
pub fn render(art: CursorArt, scale: f32, look: CursorLook) -> CursorImage {
    let scale = scale.max(0.5);
    let (parts, turn, hot) = layout(art);
    let size = libm::ceilf(UNITS * scale) as usize;
    let (sin, cos) = (libm::sinf(-turn), libm::cosf(-turn));
    // A sample point on the screen, in the unturned square's units.
    let unit = |x: f32, y: f32| {
        let (u, v) = (x / scale - 12.0, y / scale - 12.0);
        (u * cos - v * sin + 12.0, u * sin + v * cos + 12.0)
    };
    // The unit point that points, turned onto the screen.
    let (hx, hy) = {
        let (u, v) = (hot.0 - 12.0, hot.1 - 12.0);
        let (s, c) = (libm::sinf(turn), libm::cosf(turn));
        (u * c - v * s + 12.0, u * s + v * c + 12.0)
    };
    let hot = (
        ((hx * scale) as usize).min(size.saturating_sub(1)),
        ((hy * scale) as usize).min(size.saturating_sub(1)),
    );
    let mut px = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            // Coverage of the shadow, the halo, the ink and the accent.
            let mut cover = [0u32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let (fx, fy) = (
                        x as f32 + (sx as f32 + 0.5) / 4.0,
                        y as f32 + (sy as f32 + 0.5) / 4.0,
                    );
                    let p = unit(fx, fy);
                    let below = unit(fx, fy - SHADOW_DROP * scale);
                    let mut near = f32::MAX;
                    let mut shade = f32::MAX;
                    let mut ink = false;
                    let mut accent = false;
                    for &(part, paint) in parts {
                        let d = outside(part, p);
                        near = near.min(d);
                        shade = shade.min(outside(part, below));
                        if d == 0.0 {
                            match paint {
                                Paint::Ink => ink = true,
                                Paint::Accent => accent = true,
                            }
                        }
                    }
                    cover[0] += u32::from(shade <= HALO + SHADOW_SPREAD);
                    cover[1] += u32::from(near <= HALO);
                    cover[2] += u32::from(ink);
                    cover[3] += u32::from(accent);
                }
            }
            let [shadow, halo, ink, accent] = cover.map(|c| c as f32 / 16.0);
            // Back to front, premultiplied: shadow, halo, ink, accent.
            let mut out = [0.0f32; 4];
            let mut over = |rgb: [u8; 3], alpha: f32| {
                for c in 0..3 {
                    out[c] = rgb[c] as f32 / 255.0 * alpha + out[c] * (1.0 - alpha);
                }
                out[3] = alpha + out[3] * (1.0 - alpha);
            };
            over([0, 0, 0], shadow * SHADOW_ALPHA);
            over(look.halo, halo * HALO_ALPHA);
            over(look.ink, ink);
            over(look.accent, accent);
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
            px.push(byte(out[3]) << 24 | byte(out[0]) << 16 | byte(out[1]) << 8 | byte(out[2]));
        }
    }
    CursorImage {
        w: size,
        h: size,
        hot,
        px,
    }
}

/// Blends `pixel` (premultiplied `0xAARRGGBB`) over `rgb`.
pub fn over(rgb: [u8; 3], pixel: u32) -> [u8; 3] {
    let a = pixel >> 24;
    let src = [(pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff];
    core::array::from_fn(|c| {
        ((src[c] * 255 + u32::from(rgb[c]) * (255 - a) + 127) / 255).min(255) as u8
    })
}

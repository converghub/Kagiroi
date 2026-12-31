//! The colors and the sizes of the window.

use super::art::{Rgb, Stuff};
use crate::ui::shell::mix;
use crate::ui::text::vector::{VectorFace, VectorTextStyle};

/// How the window looks: the theme's colors, and what its own unit takes on
/// this display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub ground: Rgb,
    /// What the files lie on.
    pub pane: Rgb,
    /// What lies above everything: a menu, a message.
    pub raised: Rgb,
    pub ink: Rgb,
    pub soft: Rgb,
    pub line: Rgb,
    pub line_strength: f32,
    pub tone: Rgb,
    pub bad: Rgb,
    /// Dark ink on light paper.
    pub light: bool,
    /// Every surface has the same color, and lines tell them apart.
    pub plain: bool,
    pub face: VectorFace,
    /// Pixels to a hundred units.
    pub scale: i32,
}

impl Look {
    pub fn px(&self, v: f32) -> f32 {
        v * self.scale as f32 / 100.0
    }

    /// The same in whole pixels.
    pub fn whole(&self, v: f32) -> f32 {
        libm::roundf(self.px(v))
    }

    /// A line as thin as it can be seen.
    pub fn hair(&self) -> f32 {
        libm::roundf(self.px(1.0)).max(1.0)
    }

    /// Text whose letters are set `em` units large. The faces give their
    /// size from the highest to the lowest point of a line.
    pub fn text(&self, em: f32, color: Rgb) -> VectorTextStyle {
        self.text_in(self.face, em, color)
    }

    /// A text that stands out. Twice the ink is too much for letters that are
    /// drawn with few pixels.
    pub fn strong(&self, style: VectorTextStyle) -> VectorTextStyle {
        if self.scale >= 140 {
            style.semibold()
        } else {
            style
        }
    }

    pub fn text_in(&self, face: VectorFace, em: f32, color: Rgb) -> VectorTextStyle {
        let line = match face {
            VectorFace::Cantarell => 1.344,
            VectorFace::Inter => 1.21,
            VectorFace::FiraMono => 1.2,
        };
        let px = libm::roundf(self.px(em) * line).max(6.0) as u16;
        VectorTextStyle::new(px, color).face(face)
    }

    /// `color` at `strength` as it shows on `under`.
    pub fn on(under: Rgb, color: Rgb, strength: f32) -> Rgb {
        mix(under, color, strength)
    }

    pub fn stuff(&self) -> Stuff {
        if self.light {
            Stuff {
                back: [0xC9, 0xC7, 0xC1],
                front: [0xDC, 0xDA, 0xD4],
                shine: 160,
                edge: 70,
                ground: mix(self.pane, self.ink, 0.06),
                ink: self.ink,
            }
        } else {
            Stuff {
                back: [0x36, 0x37, 0x3C],
                front: [0x2A, 0x2B, 0x30],
                shine: 100,
                edge: 50,
                ground: mix(self.pane, self.ink, 0.06),
                ink: self.ink,
            }
        }
    }
}

//! Bindings for the depth-tested pass. Each material owns a vertex and
//! fragment program. Positions in the immutable stream share one camera
//! and one light encoding with the shell. Sky and paper use the same
//! vertex layout, and therefore need no additional resource.
use super::{CommandStream, Error, FIRST, LAYOUT, shader_id};

use super::super::encode_tgsi;

macro_rules! materials {
    ($($id:ident => ($vertex:expr, $fragment:expr)),+ $(,)?) => {
        #[derive(Clone, Copy)]
        #[repr(u8)]
        pub(super) enum Material { $($id),+ }
        pub(super) const PROGRAMS: &[&[u8]] = &[
            $(tgsi!($vertex), tgsi!($fragment)),+
        ];
    };
}
// The build graph can verify individual shader inputs only when each
// include names its file literally. Keep both stages next to their enum id.
materials! {
    Surface => (include_bytes!("surface.vert.tgsi"), include_bytes!("surface.frag.tgsi")),
    Box => (include_bytes!("box.vert.tgsi"), include_bytes!("box.frag.tgsi")),
    Stroke => (include_bytes!("stroke.vert.tgsi"), include_bytes!("stroke.frag.tgsi")),
    Light => (include_bytes!("light.vert.tgsi"), include_bytes!("light.frag.tgsi")),
    Paper => (include_bytes!("paper.vert.tgsi"), include_bytes!("paper.frag.tgsi")),
    Traffic => (include_bytes!("traffic.vert.tgsi"), include_bytes!("traffic.frag.tgsi")),
    Sky => (include_bytes!("sky.vert.tgsi"), include_bytes!("sky.frag.tgsi")),
    Lens => (include_bytes!("lens.vert.tgsi"), include_bytes!("lens.frag.tgsi")),
    Daybreak => (include_bytes!("dawn.vert.tgsi"), include_bytes!("dawn.frag.tgsi")),
    Vermillion => (include_bytes!("vermillion.vert.tgsi"), include_bytes!("vermillion.frag.tgsi")),
    Shower => (include_bytes!("shower.vert.tgsi"), include_bytes!("shower.frag.tgsi")),
    Expanse => (include_bytes!("expanse.vert.tgsi"), include_bytes!("expanse.frag.tgsi")),
}

// virgl_hw.h. An attribute is offset in bytes, instance divisor,
// vertex buffer slot, and the exact fetch format. Integer inputs are
// scaled to floats without normalization except for RGBA colors.
const FLOAT4: u32 = 31;
const U16: u32 = 52;
const U16X2: u32 = 53;
const U16X3: u32 = 54;
const I16X3: u32 = 62;
const I16X4: u32 = 63;
const RGBA8: u32 = 67;
const U8X4: u32 = 72;
const fn vertex(offset: u32, format: u32) -> [u32; 4] {
    [offset, 0, 0, format]
}
const fn instance(offset: u32, format: u32) -> [u32; 4] {
    [offset, 1, 1, format]
}

/// The outer city around the Nexus: decks of blocks from the foot of the
/// native islands out to the horizon. It has no records. `expanse.vert`
/// grows every block from its instance number, so its size costs neither
/// memory nor an upload, and a neighborhood never changes between runs.
pub(super) const EXPANSE_BLOCKS: u32 = 65_364;
/// Three faces of the cube template. The shader turns them toward the eye.
pub(super) const EXPANSE_CORNERS: u32 = 18;

impl Material {
    fn attributes(self) -> &'static [[u32; 4]] {
        const SURFACE: &[[u32; 4]] = &[
            vertex(0, I16X4),
            vertex(8, I16X4),
            vertex(16, RGBA8),
            vertex(20, RGBA8),
        ];
        const BOX: &[[u32; 4]] = &[
            vertex(0, FLOAT4),
            vertex(16, FLOAT4),
            instance(0, I16X3),
            instance(6, U16X3),
            instance(12, U8X4),
            instance(16, I16X4),
            instance(24, I16X4),
            instance(32, I16X4),
        ];
        const STROKE: &[[u32; 4]] = &[
            vertex(0, FLOAT4),
            instance(0, I16X3),
            instance(6, I16X3),
            instance(12, RGBA8),
            instance(16, U16X2),
        ];
        const LIGHT: &[[u32; 4]] = &[
            vertex(0, FLOAT4),
            instance(0, I16X3),
            instance(6, U16),
            instance(8, RGBA8),
        ];
        const MODEL: &[[u32; 4]] = &[vertex(0, FLOAT4), vertex(16, FLOAT4)];
        const TRAFFIC: &[[u32; 4]] = &[
            vertex(0, FLOAT4),
            instance(0, FLOAT4),
            instance(16, FLOAT4),
            instance(32, FLOAT4),
            instance(48, FLOAT4),
        ];
        const DAY: &[[u32; 4]] = &[
            vertex(0, FLOAT4),
            instance(0, I16X4),
            instance(8, I16X4),
            instance(16, I16X4),
            instance(24, I16X4),
            instance(32, I16X4),
            instance(40, RGBA8),
            instance(44, RGBA8),
        ];
        const SPARK: &[[u32; 4]] = &[vertex(0, FLOAT4), instance(0, FLOAT4), instance(16, FLOAT4)];
        match self {
            Self::Daybreak => DAY,
            Self::Shower => SPARK,
            Self::Surface => SURFACE,
            Self::Box => BOX,
            Self::Stroke => STROKE,
            Self::Light => LIGHT,
            Self::Paper | Self::Sky | Self::Lens | Self::Vermillion | Self::Expanse => MODEL,
            Self::Traffic => TRAFFIC,
        }
    }
    fn layout(self) -> u32 {
        let owner = match self {
            Self::Sky | Self::Lens | Self::Vermillion | Self::Expanse => Self::Paper,
            // Preserve the old handle block through the lens shader. New
            // layouts sit between the last shader and the first lens target.
            Self::Daybreak => return 0x13e,
            Self::Shower => return 0x13f,
            other => other,
        };
        LAYOUT + owner as u32
    }
    const LAYOUTS: [Self; 8] = [
        Self::Surface,
        Self::Box,
        Self::Stroke,
        Self::Light,
        Self::Paper,
        Self::Traffic,
        Self::Daybreak,
        Self::Shower,
    ];

    pub(super) fn create_layouts(s: &mut CommandStream) -> Result<(), Error> {
        for material in Self::LAYOUTS {
            let attrs = material.attributes();
            let mut words = [0; 33];
            let n = 1 + attrs.len() * 4;
            if n > words.len() {
                return Err(Error::Payload);
            }
            words[0] = material.layout();
            for (out, attr) in words[1..n].chunks_exact_mut(4).zip(attrs) {
                out.copy_from_slice(attr);
            }
            s.push(1 | (5 << 8), &words[..n])?;
        }
        Ok(())
    }

    pub(super) fn drop_layouts(s: &mut CommandStream) -> Result<(), Error> {
        for material in Self::LAYOUTS {
            s.push(3 | (5 << 8), &[material.layout()])?;
        }
        Ok(())
    }

    pub(super) fn bind(self, s: &mut CommandStream) -> Result<(), Error> {
        s.push(2 | (5 << 8), &[self.layout()])?;
        self.shade(s)
    }

    /// Change the program and keep the vertices. Every word counts: the
    /// busiest frame of the city nearly fills the one page of a request.
    pub(super) fn shade(self, s: &mut CommandStream) -> Result<(), Error> {
        for stage in 0..2u8 {
            s.push(
                31,
                &[shader_id(FIRST + 2 * self as u8 + stage), u32::from(stage)],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_program_is_paired_and_has_a_terminated_wire_image() {
        assert_eq!(PROGRAMS.len(), 24);
        assert!(super::super::shader_id(super::super::LAST) < Material::Daybreak.layout());
        for (stage, text) in PROGRAMS.iter().enumerate() {
            assert!(text.starts_with(if stage % 2 == 0 { b"VERT\n" } else { b"FRAG\n" }));
            assert!(text.ends_with(b"END\n\0"));
            assert_eq!(text.iter().filter(|&&b| b == 0).count(), 1);
            assert!(!text.contains(&b'#'));
        }
        for (i, m) in Material::LAYOUTS.iter().enumerate() {
            if i < 6 {
                assert_eq!(m.layout(), LAYOUT + i as u32);
                assert!(m.layout() < super::super::CLIP);
            } else {
                assert_eq!(m.layout(), 0x13e + (i as u32 - 6));
                assert!(m.layout() < 0x140);
            }
            assert!(m.attributes().len() <= 8);
        }
        assert_eq!(Material::Sky.layout(), Material::Paper.layout());
        assert_eq!(Material::Lens.layout(), Material::Paper.layout());
        assert_eq!(Material::Vermillion.layout(), Material::Paper.layout());
        assert_eq!(Material::Expanse.layout(), Material::Paper.layout());
    }

    // The number of instances is stated twice: by the draw, and by the table
    // of decks in the shader. One too few cuts a gap into the last ring; one
    // too many puts blocks on a deck that does not exist.
    #[test]
    fn the_outer_city_draws_exactly_the_blocks_of_its_decks() {
        let rows: std::vec::Vec<[f32; 4]> = include_str!("expanse.vert.tgsi")
            .lines()
            .filter_map(|line| line.strip_prefix("IMM[")?.split_once('{'))
            .map(|(_, rest)| {
                let mut n = rest.split_once('}').unwrap().0.split(',');
                core::array::from_fn(|_| n.next().unwrap().trim().parse().unwrap())
            })
            .collect();
        let mut blocks = 0.;
        for deck in rows[1..].chunks_exact(3).take(8) {
            let ([first, around, inner, growth], [_, low, high, step]) = (deck[0], deck[1]);
            assert_eq!(first, blocks);
            assert!(inner > 0. && growth > 0. && 0. < low && low < high);
            let rings = (1. / step).round();
            assert!((rings * step - 1.).abs() < 1e-5);
            // Blocks stay square as the rings widen.
            assert!((growth.exp2() - 1. - core::f32::consts::TAU / around).abs() < 1e-3);
            let [sin, cos, x, z] = deck[2];
            assert!((sin * sin + cos * cos - 1.).abs() < 1e-3);
            assert!((x * x + z * z - 1.).abs() < 1e-3);
            blocks += around * rings;
        }
        assert_eq!(blocks, EXPANSE_BLOCKS as f32);
        assert_eq!(EXPANSE_CORNERS, 3 * 6);
    }
}

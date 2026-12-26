//! Highlight diffusion in display space. Four private, transient surfaces
//! (under 5 MiB together at UHD). No readback, host staging, scanout or
//! work on text. See site/spatial/lens.mjs for the corresponding WebGL pass.
use super::super::{BGRA, SAMPLER, scene::SCENE_VIEW};
use super::{Command, CommandStream, Composition, Error, Material, SurfaceGeometry};

const SCALES: [u32; 4] = [4, 4, 8, 16];
pub(super) const STEPS: u8 = 2 * SCALES.len() as u8;
const fn surface(i: usize) -> u32 {
    0x140 + 2 * i as u32
}
const fn view(i: usize) -> u32 {
    surface(i) + 1
}
pub(in super::super) const NEAR: u32 = view(1);
pub(in super::super) const FAR: u32 = view(3);

impl Composition {
    fn lens_size(&self, i: usize) -> SurfaceGeometry {
        let width = self.config.output_width.div_ceil(SCALES[i]);
        let height = self.config.output_height.div_ceil(SCALES[i]);
        SurfaceGeometry {
            width,
            height,
            stride: width * 4,
        }
    }
    pub(super) fn lens_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let i = usize::from(step / 2);
        let id = self.resource(3 + i as u32);
        if step.is_multiple_of(2) {
            let mut color = self.create_resource(id, self.lens_size(i), false, fence);
            color.word(36, (1 << 3) | (1 << 1));
            Ok(color)
        } else {
            Ok(self.resource_op(0x202, id, fence))
        }
    }
    pub(super) fn lens_objects(
        &self,
        stream: &mut CommandStream,
        create: bool,
    ) -> Result<(), Error> {
        for i in 0..SCALES.len() {
            let id = self.resource(3 + i as u32);
            if create {
                stream.push(1 | (8 << 8), &[surface(i), id, BGRA, 0, 0])?;
                stream.push(1 | (6 << 8), &[view(i), id, BGRA | (2 << 24), 0, 0, 0x688])?;
            } else {
                stream.push(3 | (6 << 8), &[view(i)])?;
                stream.push(3 | (8 << 8), &[surface(i)])?;
            }
        }
        Ok(())
    }
    pub(super) fn append_diffusion(&self, s: &mut CommandStream, ink: bool) -> Result<(), Error> {
        Material::Lens.bind(s)?;
        // The first six vertices are the clip-space sky. Shares the same
        // layout, and no depth attachment or new vertex buffer is needed.
        s.push(6, &[32, 0, self.resource(1)])?;
        s.push(18, &[1, 0, SAMPLER])?;
        let mut source = SCENE_VIEW;
        let mut step = [0.; 2];
        for (i, offset) in [[1.2, 1.2], [2.2, 2.2], [2.75, 2.2], [0., 0.]]
            .into_iter()
            .enumerate()
        {
            let size = self.lens_size(i);
            let width = size.width as f32;
            let height = size.height as f32;
            let x = (width * 0.5).to_bits();
            let y = (height * 0.5).to_bits();
            let z = 0.5f32.to_bits();
            if i == 0 {
                step = [0.25 / width, 0.25 / height];
            }
            s.push(5, &[1, 0, surface(i)])?;
            if i == 0 || SCALES[i - 1] != SCALES[i] {
                s.push(4, &[0, x, y, z, x, y, z])?;
            }
            s.push(
                12,
                &[
                    1,
                    0,
                    step[0].to_bits(),
                    step[1].to_bits(),
                    f32::from(u8::from(i == 0)).to_bits(),
                    f32::from(u8::from(ink)).to_bits(),
                ],
            )?;
            s.push(10, &[1, 0, source])?;
            s.push(8, &[0, 6, 4, 0, 1, 0, 0, 0, 0, 0, 5, 0])?;
            step = [offset[0] / width, offset[1] / height];
            source = view(i);
        }
        s.push(10, &[1, 0, 0])
    }
}

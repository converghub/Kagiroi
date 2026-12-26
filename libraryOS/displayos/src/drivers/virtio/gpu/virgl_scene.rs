//! A 2x2 supersampling pass for projected geometry. The target is transient,
//! lazy, and owned by this desktop generation. It never gains guest backing
//! or becomes a scanout. Text and ordinary desktop frames stay single-sampled.
use super::{
    BGRA, BOOT_VIEW, Command, CommandStream, Composition, Error, INK_SURFACE, SAMPLER, SHADERS,
    SurfaceGeometry, VIEWS, cmd,
};

pub(super) const SCENE_SURFACE: u32 = 0x118;
pub(super) const SCENE_VIEW: u32 = 0x119;

#[derive(Default)]
pub(super) struct Scene {
    samples: u32,
    pub(super) range: Option<[u32; 2]>,
    pub(super) resident: bool,
}

impl Scene {
    pub(super) fn for_display(width: u32, height: u32) -> Self {
        // Capset 1's max_samples says nothing about BGRA multisample
        // support. Use the same texture format as the verified desktop.
        // Bound the private surface to 8192 per side and 135 MiB at most.
        let supported = width <= 4096 && height <= 4096 && width * height <= 4096 * 2160;
        Self {
            samples: if supported { 4 } else { 1 },
            ..Self::default()
        }
    }
}

impl Composition {
    /// Instance [begin-1] is a premultiplied resolve quad, [begin, end)
    /// the projected geometry. All other brushes are ordinary shell UI.
    pub fn set_scene(
        &mut self,
        range: Option<[u32; 2]>,
        projection: Option<super::Projection>,
    ) -> Result<(), Error> {
        self.next_desktop_frame()?;
        if let Some([begin, end]) = range {
            let count = self.grain_draw.ok_or(Error::Order)?.count;
            if !self.ink
                || begin == 0
                || begin > end
                || (begin == end
                    && (projection.is_none() || !self.has_resident_world() || self.audit_ink))
                || end > count
                || (self.passage && end == count)
            {
                return Err(Error::Geometry);
            }
        }
        if let Some(view) = projection {
            range.ok_or(Error::Geometry)?;
            self.validate_projection(&view)?;
        }
        self.scene.range = range;
        self.world.projection = projection;
        Ok(())
    }

    pub fn resident_scene_samples(&self) -> u32 {
        if self.scene.resident {
            self.scene.samples
        } else {
            1
        }
    }

    pub(super) fn resolve_range(&self) -> Option<[u32; 2]> {
        if self.ink
            && self.grain_draw.is_some()
            && self.scene.samples > 1
            && !self.audit
            // The window witness starts by reading the complete desktop
            // from scanout. Keep the resident world underneath it. Ink and
            // grain comparisons continue to use the original reference.
            && (!self.audit_windows || (self.has_resident_world() && self.world.projection.is_some()))
            && !self.audit_ink
        {
            self.scene.range
        } else {
            None
        }
    }

    pub(super) fn needs_scene_target(&self) -> bool {
        !self.scene.resident && self.resolve_range().is_some()
    }

    fn scene_resource(&self) -> Result<u32, Error> {
        // Ranges 1..=10 and 11..=20 are reserved for the two generations
        // that can coexist during a resize. Their scene targets are 21/31.
        self.config
            .output_resource
            .checked_add(20)
            .ok_or(Error::Identity)
    }

    pub(super) fn scene_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let id = self.scene_resource()?;
        match step {
            0 => {
                let geometry = SurfaceGeometry {
                    width: self
                        .config
                        .output_width
                        .checked_mul(2)
                        .ok_or(Error::Geometry)?,
                    height: self
                        .config
                        .output_height
                        .checked_mul(2)
                        .ok_or(Error::Geometry)?,
                    stride: self
                        .config
                        .output_stride
                        .checked_mul(2)
                        .ok_or(Error::Geometry)?,
                };
                let mut resource = self.create_resource(id, geometry, false, fence);
                resource.word(36, (1 << 3) | (1 << 1));
                Ok(resource)
            }
            1 => Ok(self.resource_op(0x202, id, fence)),
            2 => self.submit(
                &[
                    cmd(1, 8, 5),
                    SCENE_SURFACE,
                    id,
                    BGRA,
                    0,
                    0,
                    cmd(1, 6, 6),
                    SCENE_VIEW,
                    id,
                    BGRA | (2 << 24),
                    0,
                    0,
                    0x688,
                ],
                fence,
            ),
            _ => Err(Error::Order),
        }
    }

    pub(super) fn scene_cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        match step {
            0 => self.submit(
                &[cmd(3, 6, 1), SCENE_VIEW, cmd(3, 8, 1), SCENE_SURFACE],
                fence,
            ),
            1 => Ok(self.resource_op(0x203, self.scene_resource()?, fence)),
            2 => Ok(self.resource_op(0x102, self.scene_resource()?, fence)),
            _ => Err(Error::Order),
        }
    }

    /// The cached brush list is in window-local coordinates. Recheck its
    /// destination and the terminal cutout on every frame, even on reuse.
    /// Window readback and the desktop side of a transition stay complete.
    pub(super) fn desktop_hidden(&self) -> bool {
        !self.audit_windows
            && self.active_projection().is_some_and(|p| p.covers_shell)
            && self.resolve_range().is_some_and(|[a, b]| a == b)
            && self.grain_draw.is_some_and(|draw| {
                let (w, h) =
                    super::raster::logical(self.config.output_width, self.config.output_height);
                let (width, height) = (w as f32, h as f32);
                draw.uniforms[4..8] == [0, 0, width.to_bits(), height.to_bits()]
                    && draw.uniforms[8..12] == [0; 4]
            })
    }

    /// World colors are display-referred. Applying the desktop's light
    /// a second time lifts dark blues when a transition ends. An audit or
    /// a plain ink list still targets the CPU-comparable UI surface.
    pub(super) fn ink_on_frame(&self) -> bool {
        self.passage || self.active_projection().is_some()
    }

    /// App windows form a prefix. The pointer and anything it carries
    /// must stay above the transition. A readback uses its original order.
    pub(super) fn passage_windows(&self) -> u8 {
        if !self.passage || self.audit_windows || self.resolve_range().is_none() {
            return 0;
        }
        self.windows()
            .iter()
            .take_while(|q| q.id < super::CARRY_QUAD_IDS[0] || q.id == super::TERMINAL_CELLS_ID)
            .count() as u8
    }

    /// The city's four samples have been resolved into the private frame.
    /// The scene texture is free until the next camera. With the restored
    /// native viewport its lower-left quarter holds the desktop 1:1. The
    /// opaque light draw covers that rectangle before any window blends.
    pub(super) fn begin_desktop_layer(&self, s: &mut CommandStream) -> Result<(), Error> {
        s.push(5, &[1, 0, SCENE_SURFACE])?;
        self.append_desktop(s)
    }

    /// Mix the *complete* desktop once. Alpha on each overlapping window
    /// separately would expose the text behind it halfway through a trip.
    pub(super) fn finish_desktop_layer(&self, s: &mut CommandStream) -> Result<(), Error> {
        let draw = self.grain_draw.ok_or(Error::Order)?;
        let buffer = self.grain_buffer.ok_or(Error::Backing)?;
        s.push(5, &[1, 0, self.frame_target()])?;
        s.push(2 | (5 << 8), &[super::GRAIN_ELEMENTS])?;
        let mut constants = [0; 18];
        constants[2..].copy_from_slice(&draw.uniforms[..16]);
        for (stage, shader) in super::INK_SHADERS.into_iter().enumerate() {
            s.push(31, &[shader, stage as u32])?;
            constants[0] = stage as u32;
            s.push(12, &constants)?;
        }
        s.push(10, &[1, 0, BOOT_VIEW, SCENE_VIEW])?;
        Self::instance_batch(
            s,
            buffer.id,
            6,
            draw.count.checked_sub(1).ok_or(Error::Geometry)?,
            1,
        )?;
        s.push(10, &[1, 0, VIEWS[1], 0])?;
        s.push(2 | (5 << 8), &[super::ELEMENTS])
    }

    pub(super) fn append_ink(
        &self,
        stream: &mut CommandStream,
        id: u32,
        count: u32,
    ) -> Result<(), Error> {
        let draw = |stream: &mut CommandStream, first: u32, end: u32| {
            if first > end || end > count {
                return Err(Error::Geometry);
            }
            if first == end {
                return Ok(());
            }
            Self::instance_batch(stream, id, 6, first, end - first)
        };
        let visible = count
            .checked_sub(u32::from(self.passage))
            .ok_or(Error::Geometry)?;
        let direct = self.ink_on_frame();
        let target = if direct {
            self.frame_target()
        } else {
            INK_SURFACE
        };
        if let Some([begin, end]) = self.resolve_range() {
            if !self.scene.resident {
                return Err(Error::Order);
            }
            let viewport = |scale: f32| {
                let x = (self.config.output_width as f32 * scale).to_bits();
                let y = (self.config.output_height as f32 * scale).to_bits();
                let z = 0.5f32.to_bits();
                [0, x, y, z, x, y, z]
            };
            // Rasterize geometry only at 2x2. Transparent clear and OVER
            // preserve the correct coverage of overlapping faces and lines.
            if self.active_projection().is_some() {
                if !self.has_resident_world() {
                    return Err(Error::Order);
                }
            } else {
                stream.push(5, &[1, 0, SCENE_SURFACE])?;
                stream.push(4, &viewport(1.))?;
                stream.push(7, &[4, 0, 0, 0, 0, 0, 0, 0])?;
                draw(stream, begin, end)?;
                stream.push(4, &viewport(0.5))?;
            }
            // One linear sample at the center of each four-texel block.
            // The resident pass already left the frame target bound.
            if self.active_projection().is_some() {
                stream.push(18, &[1, 0, SAMPLER, SAMPLER, SAMPLER, SAMPLER])?;
                stream.push(
                    10,
                    &[
                        1,
                        0,
                        BOOT_VIEW,
                        SCENE_VIEW,
                        super::world::NEAR,
                        super::world::FAR,
                    ],
                )?;
                draw(stream, 0, begin)?;
                stream.push(10, &[1, 0, BOOT_VIEW, 0, 0, 0])?;
            } else {
                stream.push(5, &[1, 0, target])?;
                stream.push(18, &[1, 0, SAMPLER, SAMPLER])?;
                stream.push(10, &[1, 0, BOOT_VIEW, SCENE_VIEW])?;
                draw(stream, 0, begin)?;
                stream.push(10, &[1, 0, BOOT_VIEW, 0])?;
            }
            draw(stream, end, visible)?;
        } else {
            if !direct {
                stream.push(5, &[1, 0, target])?;
            }
            if let Some([begin, _]) = self.scene.range {
                // Skip only the resolve quad on an audit or oversized display.
                draw(stream, 0, begin - 1)?;
                draw(stream, begin, visible)?;
            } else {
                draw(stream, 0, visible)?;
            }
        }
        if self.passage && self.passage_windows() == 0 {
            // The last quad is the only reader of the real desktop. Reuse
            // both desktop textures and its fragment program, avoiding an
            // extra 4K render target or a second implementation of the light.
            stream.push(31, &[SHADERS[1], 1])?;
            stream.push(10, &[1, 0, VIEWS[0], VIEWS[1]])?;
            draw(stream, visible, count)?;
        } else if !direct {
            stream.push(5, &[1, 0, self.frame_target()])?;
        }
        Ok(())
    }
}

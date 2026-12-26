//! Depth-tested, indexed world rendering on the desktop's own context.
//! Geometry is immutable for the life of that context. Reuse the existing
//! particle staging area between fences, then restore the regular UI upload.
//! No new guest mapping, scanout surface or transfer authority is necessary.
use super::scene::SCENE_SURFACE;
use super::{Command, CommandStream, Composition, Error, Phase, StagingKind, SurfaceGeometry, cmd};

#[path = "lens.rs"]
mod lens;
pub(super) use lens::{FAR, NEAR};
#[path = "materials.rs"]
mod materials;
use materials::{EXPANSE_BLOCKS, EXPANSE_CORNERS, Material, PROGRAMS};
#[path = "pack.rs"]
mod pack;
use pack::{INTERNET, Pack, SOURCE};

const DEPTH_FORMAT: u32 = 18; // Z32_FLOAT
const DEPTH: u32 = 0x11a;
const WRITE: u32 = 0x11b;
const READ: u32 = 0x11c;
const LAYOUT: u32 = 0x11d;
const CLIP: u32 = 0x123;
const SHADER: u32 = 0x124;
pub(super) const FIRST: u8 = 10;
pub(super) const LAST: u8 = FIRST + PROGRAMS.len() as u8 - 1;
const LENS_START: u8 = 6;
pub(super) const FINISH_INIT: u8 = LENS_START + lens::STEPS;
pub(super) const FINISH_CLEANUP: u8 = FINISH_INIT;
pub(super) const CLEANUP: usize = FINISH_CLEANUP as usize + 1;
// The last fragment packet can also carry a six-word LINK_SHADER.
pub(super) const PROGRAM_CHUNK: usize = super::DESKTOP_COMMAND_BYTES - 32 - 24 - 7 * 4;
// A frame can split the shader programs at any command boundary.
// Include both admit and complete, plus staging / transfer / copy per
// immutable block. Preserve the bound for the surrounding UI and windows.
const fn program_chunks() -> usize {
    let chunk = PROGRAM_CHUNK;
    let mut chunks = 0;
    let mut i = 0;
    while i < PROGRAMS.len() {
        chunks += PROGRAMS[i].len().div_ceil(chunk);
        i += 1;
    }
    chunks
}
pub(crate) const FLIGHT_STEPS: usize =
    48 + 2 * (FINISH_INIT as usize + 1 + program_chunks()) + 5 * pack::BLOCKS as usize + 2;

pub(super) fn source(kind: u8) -> Result<&'static [u8], Error> {
    PROGRAMS
        .get(usize::from(kind.checked_sub(FIRST).ok_or(Error::Payload)?))
        .copied()
        .ok_or(Error::Payload)
}
pub(super) fn shader_id(kind: u8) -> u32 {
    SHADER + u32::from(kind - FIRST)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Projection {
    pub layer: u8,
    /// A resident resolve and its surrounding opaque ground fill the shell.
    pub covers_shell: bool,
    /// x, y, width, height in shell pixels, from top left.
    pub area: [u32; 4],
    /// Three camera rows, lens / near clip, and time / material controls.
    /// The last four rows carry the view-space paper pose and its hinge.
    pub camera: [u32; 36],
    /// Daybreak VS constants 9..15. The camera and actor slots never move.
    pub wake: [u32; 28],
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WorldStats {
    pub linked_pairs: u8,
    pub prelink_us: u64,
    pub longest_pair_us: u64,
    pub idle_blocks: u8,
    pub idle_transfer_us: u64,
    pub longest_block_us: u64,
    pub frames: u32,
    pub compact: u32,
    pub occluded: u32,
    pub first_us: u64,
    /// Cumulative checkpoints from the first submit. Decode is a subset of upload.
    pub first_setup_us: u64,
    pub first_upload_us: u64,
    pub first_ready_us: u64,
    pub first_draw_us: u64,
    pub decode_us: u64,
    pub bytes: u64,
    pub steady_bytes: u64,
    pub steady_us: u64,
    pub steady_scene_us: u64,
}

#[derive(Default)]
pub(super) struct World {
    pub stats: WorldStats,
    pack: Option<Pack>,
    pub projection: Option<Projection>,
    pub resident: bool,
    // Buffers can outlive a partial upload. This is independent of
    // scene color/depth, layouts and the right to draw from them.
    pub buffers_ready: bool,
    copied: u8,
    idle_frame: Option<u64>,
    next_idle_ms: u64,
}
impl World {
    pub(super) fn available(&self) -> bool {
        self.pack.is_some()
    }
    pub fn for_device(caps: &[u8]) -> Self {
        // The fixed renderer exposes texture support for depth formats in
        // capset 1's sampler mask. Keep the conventional projection without it.
        let depth = u32::from_le_bytes(caps[4..8].try_into().unwrap()) & (1 << DEPTH_FORMAT) != 0;
        Self {
            pack: if depth {
                Pack::parse(SOURCE, INTERNET).ok()
            } else {
                None
            },
            ..Self::default()
        }
    }
}

impl Composition {
    /// Sample only a completed output flush. Cold upload is reported
    /// separately so steady-state averages cannot hide its cost.
    pub fn record_world_flush(&mut self, micros: u64, bytes: u64, scene_us: u64) {
        if self.active_projection().is_none() || !self.has_resident_world() {
            return;
        }
        let Some([begin, end]) = self.resolve_range() else {
            return;
        };
        let hidden = self.desktop_hidden();
        let s = &mut self.world.stats;
        s.occluded = s.occluded.saturating_add(u32::from(hidden));
        if s.frames == 0 {
            s.first_us = micros;
            s.bytes = bytes;
        } else {
            s.steady_bytes = s.steady_bytes.saturating_add(bytes);
            s.steady_us = s.steady_us.saturating_add(micros);
            s.steady_scene_us = s.steady_scene_us.saturating_add(scene_us);
        }
        s.frames = s.frames.saturating_add(1);
        s.compact = s.compact.saturating_add(u32::from(begin == end));
    }
    /// Read the clock only at prelink and cold milestones. This counts the
    /// accepted commands and their waits, not just CPU command construction.
    pub fn note_world_start(&mut self, accepted: Phase, elapsed_us: impl FnOnce() -> u64) {
        if self.world.stats.frames != 0 {
            return;
        }
        match accepted {
            Phase::Shader { kind, .. }
                if self.prelink_pair(kind) && !matches!(self.phase, Phase::Shader { .. }) =>
            {
                let us = elapsed_us();
                let stats = &mut self.world.stats;
                stats.prelink_us = stats.prelink_us.saturating_add(us);
                stats.longest_pair_us = stats.longest_pair_us.max(us);
            }
            Phase::WorldCopy(_) if self.world.projection.is_none() => {
                let us = elapsed_us();
                let stats = &mut self.world.stats;
                stats.idle_blocks += 1;
                stats.idle_transfer_us = stats.idle_transfer_us.saturating_add(us);
                stats.longest_block_us = stats.longest_block_us.max(us);
            }
            Phase::WorldInit(FINISH_INIT) if self.world.resident => {
                let us = elapsed_us();
                self.world.stats.first_setup_us = us;
                self.world.stats.first_upload_us = us;
            }
            Phase::Shader { .. } | Phase::WorldInit(FINISH_INIT)
                if self.world.projection.is_some()
                    && matches!(self.phase, Phase::Staging(StagingKind::World(_))) =>
            {
                self.world.stats.first_setup_us = elapsed_us()
            }
            Phase::WorldCopy(_) if self.world.resident => {
                self.world.stats.first_upload_us = elapsed_us()
            }
            _ if self.phase == Phase::DesktopDraw && self.active_projection().is_some() => {
                self.world.stats.first_ready_us = elapsed_us()
            }
            Phase::DesktopDraw if self.active_projection().is_some() => {
                self.world.stats.first_draw_us = elapsed_us()
            }
            _ => {}
        }
    }
    pub fn note_world_decode(&mut self, micros: u64) {
        if self.world.projection.is_some() {
            self.world.stats.decode_us = self.world.stats.decode_us.saturating_add(micros);
        }
    }
    pub fn world_stats(&self) -> WorldStats {
        self.world.stats
    }
    pub fn has_resident_world(&self) -> bool {
        self.scene.resident && self.world.resident
    }
    pub(super) fn validate_projection(&self, p: &Projection) -> Result<(), Error> {
        let [x, y, w, h] = p.area;
        let (ui_w, ui_h) =
            super::raster::logical(self.config.output_width, self.config.output_height);
        let marker = f32::from_bits(p.camera[17]);
        let valid_day = marker == -1.
            && (0.0..=1.).contains(&f32::from_bits(p.camera[19]))
            && (-1.0..=1.).contains(&f32::from_bits(p.camera[18]))
            && p.camera[12..14].iter().all(|&x| f32::from_bits(x) > 0.)
            && p.wake[..24]
                .iter()
                .all(|&x| f32::from_bits(x).abs() <= 4096.)
            && (0.0..=0.811).contains(&f32::from_bits(p.wake[24]))
            && p.wake[25..27]
                .iter()
                .all(|&x| f32::from_bits(x).abs() <= 0.2)
            && (0.02..=0.85).contains(&f32::from_bits(p.wake[27]));
        if usize::from(p.layer) >= pack::LAYERS
            || (if p.layer == 4 {
                !valid_day
            } else {
                marker < 0. || p.wake != [0; 28]
            })
            || w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|edge| edge > ui_w)
            || y.checked_add(h).is_none_or(|edge| edge > ui_h)
            || p.camera.iter().any(|&v| !f32::from_bits(v).is_finite())
        {
            return Err(Error::Geometry);
        }
        Ok(())
    }
    pub(in super::super) fn active_projection(&self) -> Option<Projection> {
        self.resolve_range()?;
        self.world.pack?;
        if self.pixel_witness_required(self.frame.as_ref()?.ordinal) {
            return None;
        }
        self.world.projection
    }
    /// Offer one shader pair, then at most one immutable block per
    /// quiet refresh. Never request a redraw or allocate scene targets.
    /// Do not start speculative work on an input, witness or motion frame.
    pub fn offer_idle_work(&mut self, now_ms: u64, last_input_ms: u64) {
        self.world.idle_frame = (now_ms.saturating_sub(last_input_ms) >= 700
            && now_ms >= self.world.next_idle_ms)
            .then_some(now_ms);
    }

    fn next_program(&self) -> Option<Phase> {
        let kind = FIRST + 2 * self.world.stats.linked_pairs;
        (kind <= LAST).then_some(Phase::Shader { kind, offset: 0 })
    }

    pub(super) fn initialized_world(&mut self) -> Result<Phase, Error> {
        if let Some(phase) = self.next_program() {
            return Ok(phase);
        }
        if self.world.copied < self.pack()?.blocks {
            return Ok(Phase::Staging(StagingKind::World(self.world.copied)));
        }
        self.world.resident = true;
        Ok(self.first_transfer())
    }

    // Limit speculative memory to one output frame. Even on UHD, color,
    // depth and lens targets still wait for an actual camera. A smaller
    // display can link programs without allocating any 3D buffers.
    fn idle_block(&mut self, now: u64) -> Option<Phase> {
        let data = self.world.pack?;
        if data.vertices.checked_add(data.indices)? > self.config.backing_bytes
            || self.world.copied >= data.blocks
            || self.grain_draw.is_none()
        {
            return None;
        }
        self.world.next_idle_ms = now.saturating_add(90);
        // Staging temporarily borrows the brush buffer. Even a reused
        // Arc must be transferred again before drawing the desktop.
        self.upload_grains = true;
        Some(if self.world.buffers_ready {
            Phase::Staging(StagingKind::World(self.world.copied))
        } else {
            Phase::WorldInit(2)
        })
    }

    pub(super) fn prelink_pair(&self, kind: u8) -> bool {
        (FIRST..=LAST).contains(&kind) && kind % 2 == 1 && self.world.projection.is_none()
    }
    pub(super) fn prepare_world(&mut self) -> Phase {
        let offer = self.world.idle_frame.take();
        if self.active_projection().is_none() {
            if let Some(now) = offer
                && self.ink
                && !self.passage
                && self.scene.range.is_none()
                && self.world.projection.is_none()
                && !self.world.resident
                && self.world.available()
                && self.boot_texture.is_some()
                && !self.audit
                && !self.audit_ink
                && !self.audit_windows
                && self
                    .frame
                    .as_ref()
                    .is_some_and(|f| !self.pixel_witness_required(f.ordinal))
            {
                if let Some(phase) = self.next_program() {
                    self.world.next_idle_ms = now.saturating_add(180);
                    return phase;
                }
                if let Some(phase) = self.idle_block(now) {
                    return phase;
                }
            }
            return self.first_transfer();
        }
        if self.world.resident {
            return self.first_transfer();
        }
        // The staging buffer will no longer hold the previous brush list,
        // including if this frame reused its Arc.
        self.upload_grains = true;
        Phase::WorldInit(0)
    }
    fn pack(&self) -> Result<&Pack, Error> {
        self.world.pack.as_ref().ok_or(Error::Order)
    }
    fn block(&self, id: u8) -> Result<pack::Block<'static>, Error> {
        self.pack()?.block(SOURCE, INTERNET, id)
    }
    pub(super) fn block_size(&self, id: u8) -> Option<u32> {
        let bytes = self.block(id).ok()?.bytes;
        (bytes <= self.grain_buffer?.bytes).then_some(bytes)
    }
    pub fn decode_world(&self, id: u8, output: &mut [u8]) -> Result<(), Error> {
        if self.phase != Phase::Staging(StagingKind::World(id)) || self.pending.is_some() {
            return Err(Error::Order);
        }
        #[cfg_attr(not(test), cfg(feature = "dawn-virgl"))]
        return self.pack()?.decode(self.block(id)?, output);
        #[cfg(not(test))]
        #[cfg(not(feature = "dawn-virgl"))]
        {
            let _ = output;
            Err(Error::Order)
        }
    }
    pub(super) fn world_copied(&mut self, id: u8) -> Result<Phase, Error> {
        if id != self.world.copied || id >= self.pack()?.blocks {
            return Err(Error::Order);
        }
        self.world.copied += 1;
        if self.world.projection.is_none() {
            return Ok(self.first_transfer());
        }
        if self.world.copied < self.pack()?.blocks {
            return Ok(Phase::Staging(StagingKind::World(self.world.copied)));
        }
        self.world.resident = true;
        Ok(self.first_transfer())
    }
    // Output 1/11, scene 21/31. Each generation owns independent depth,
    // vertex, index and diffusion resources, even during scanout handover.
    fn resource(&self, n: u32) -> u32 {
        self.config.output_resource + 21 + n
    }
    pub(super) fn world_init(&self, step: u8, fence: u64) -> Result<Command, Error> {
        let data = self.pack()?;
        match step {
            0 => {
                let geometry = SurfaceGeometry {
                    width: self.config.output_width * 2,
                    height: self.config.output_height * 2,
                    stride: self.config.output_stride * 2,
                };
                let mut z = self.create_resource(self.resource(0), geometry, false, fence);
                z.word(32, DEPTH_FORMAT);
                z.word(36, 1);
                Ok(z)
            }
            2 | 4 => {
                let n = u32::from(step / 2);
                let bytes = if n == 1 { data.vertices } else { data.indices };
                let mut b = self.create_resource(
                    self.resource(n),
                    SurfaceGeometry {
                        width: bytes,
                        height: 1,
                        stride: 0,
                    },
                    true,
                    fence,
                );
                b.word(36, if n == 1 { 16 } else { 32 });
                Ok(b)
            }
            1 | 3 | 5 => Ok(self.resource_op(0x202, self.resource(u32::from(step / 2)), fence)),
            n if (LENS_START..FINISH_INIT).contains(&n) => self.lens_init(n - LENS_START, fence),
            FINISH_INIT => {
                let mut s = CommandStream::new();
                s.push(1 | (8 << 8), &[DEPTH, self.resource(0), DEPTH_FORMAT, 0, 0])?;
                s.push(1 | (3 << 8), &[WRITE, 15, 0, 0, 0])?; // LEQUAL, write
                s.push(1 | (3 << 8), &[READ, 13, 0, 0, 0])?; // LEQUAL, transparent
                s.push(
                    1 | (2 << 8),
                    &[
                        CLIP,
                        2 | (1 << 29) | (1 << 30),
                        1f32.to_bits(),
                        0,
                        0,
                        1f32.to_bits(),
                        0,
                        0,
                        0,
                    ],
                )?;
                Material::create_layouts(&mut s)?;
                self.lens_objects(&mut s, true)?;
                self.submit(&s.words[..s.len], fence)
            }
            _ => Err(Error::Order),
        }
    }
    pub(super) fn world_transfer(&self, id: u8, copy: bool, fence: u64) -> Result<Command, Error> {
        let grain = self.grain_buffer.ok_or(Error::Backing)?;
        let b = self.block(id)?;
        if b.bytes > grain.bytes {
            return Err(Error::Backing);
        }
        if !copy {
            return Ok(self.transfer(0x205, grain.id, b.bytes, 1, 0, fence));
        }
        let dest = self.resource(if b.index { 2 } else { 1 });
        self.submit(
            &[
                cmd(17, 0, 13),
                dest,
                0,
                b.offset,
                0,
                0,
                grain.id,
                0,
                0,
                0,
                0,
                b.bytes,
                1,
                1,
            ],
            fence,
        )
    }
    pub(super) fn world_cleanup(&self, step: u8, fence: u64) -> Result<Command, Error> {
        match step {
            0 => {
                let mut s = CommandStream::new();
                if !self.world.resident {
                    // The only protocol objects on a 2D-only desktop are the
                    // acknowledged pairs. Buffer resources have their own steps.
                    for i in 0..self.world.stats.linked_pairs * 2 {
                        s.push(3 | (4 << 8), &[shader_id(FIRST + i)])?;
                    }
                    return self.submit(&s.words[..s.len], fence);
                }
                self.lens_objects(&mut s, false)?;
                Material::drop_layouts(&mut s)?;
                for kind in FIRST..=LAST {
                    s.push(3 | (4 << 8), &[shader_id(kind)])?;
                }
                for dsa in [READ, WRITE] {
                    s.push(3 | (3 << 8), &[dsa])?;
                }
                s.push(3 | (2 << 8), &[CLIP])?;
                s.push(3 | (8 << 8), &[DEPTH])?;
                self.submit(&s.words[..s.len], fence)
            }
            1..=FINISH_CLEANUP => {
                let id = self.resource(u32::from((step - 1) / 2));
                Ok(self.resource_op(if step % 2 == 1 { 0x203 } else { 0x102 }, id, fence))
            }
            _ => Err(Error::Order),
        }
    }

    pub(super) fn append_world(&self, s: &mut CommandStream) -> Result<(), Error> {
        if !self.scene.resident || !self.world.resident {
            return Err(Error::Order);
        }
        let view = self.active_projection().ok_or(Error::Order)?;
        let data = self.pack()?;
        let layers = &data.layers;
        let (batches, traffic) = match view.layer {
            0 | 1 => (
                &layers[..=usize::from(view.layer)],
                Some(pack::Range {
                    base: pack::ROUTES,
                    count: pack::ROUTE_COUNT,
                }),
            ),
            2 => (&layers[2..3], None),
            3 => (&layers[3..4], Some(data.internet_traffic)),
            4 => (&layers[..0], None),
            _ => return Err(Error::Geometry),
        };
        let vbo = self.resource(1);
        let ibo = self.resource(2);
        let [x, y, w, h] = view.area.map(|v| v as f32);
        let uniforms = self.grain_draw.ok_or(Error::Order)?.uniforms;
        let x = x + f32::from_bits(uniforms[4]);
        let y = y + f32::from_bits(uniforms[5]);
        let n = super::raster::factor(self.config.output_width, self.config.output_height) as f32;
        let [x, y, w, h] = [x, y, w, h].map(|v| v * n);
        let width = self.config.output_width as f32;
        let height = self.config.output_height as f32;
        let viewport = |s: &mut CommandStream, w: f32, h: f32, x: f32, y: f32, depth: [f32; 2]| {
            let [a, b] = depth.map(f32::to_bits);
            s.push(
                4,
                &[0, w.to_bits(), h.to_bits(), a, x.to_bits(), y.to_bits(), b],
            )
        };
        s.push(5, &[1, DEPTH, SCENE_SURFACE])?;
        // The world occupies [1/8, 1] and the folded paper [0, 1/8].
        // Both keep their own depth order with a single clear and resolve.
        let area =
            |s: &mut CommandStream, z| viewport(s, w, h, 2. * x + w, 2. * (height - y) - h, z);
        area(s, [0.4375, 0.5625])?;
        s.push(2 | (2 << 8), &[CLIP])?;
        s.push(2 | (3 << 8), &[WRITE])?;
        s.push(7, &[5, 0, 0, 0, 0, 0, 0x3ff00000, 0])?;
        let mut constants = [0; 66];
        constants[2..38].copy_from_slice(&view.camera);
        if view.layer == 4 {
            constants[38..].copy_from_slice(&view.wake);
            s.push(12, &constants)?;
        } else {
            s.push(12, &constants[..38])?;
        }
        constants[0] = 1;
        s.push(12, &constants[..22])?;
        let faces = |s: &mut CommandStream, mesh: pack::Mesh| -> Result<(), Error> {
            if mesh.indices.count == 0 {
                return Ok(());
            }
            s.push(6, &[24, mesh.vertices.base, vbo])?;
            s.push(11, &[ibo, 4, mesh.indices.base])?;
            s.push(
                8,
                &[
                    0,
                    mesh.indices.count,
                    4,
                    1,
                    1,
                    0,
                    0,
                    0,
                    0,
                    0,
                    mesh.vertices.count - 1,
                    0,
                ],
            )
        };
        let instances =
            |s: &mut CommandStream, range: pack::Range, stride: u32, template: u32, n: u32| {
                s.push(6, &[32, template, vbo, stride, range.base, vbo])?;
                s.push(8, &[0, n, 4, 0, range.count, 0, 0, 0, 0, 0, n - 1, 0])
            };
        let triangles = |s: &mut CommandStream, base: u32, count: u32| {
            s.push(6, &[32, base, vbo])?;
            s.push(8, &[0, count, 4, 0, 1, 0, 0, 0, 0, 0, count - 1, 0])
        };
        if view.layer == 4 {
            s.push(11, &[0])?;
            Material::Daybreak.bind(s)?;
            instances(s, data.daylight.stones, pack::STONE_STRIDE, 0, 6)?;
        } else {
            Material::Surface.bind(s)?;
            for batch in batches {
                faces(s, batch.solid)?;
            }
            s.push(11, &[0])?;
            Material::Box.bind(s)?;
            for batch in batches {
                instances(s, batch.boxes, pack::BOX_STRIDE, pack::QUAD_BYTES, 36)?;
            }
            if view.layer < 2 {
                // Scenery only: no record, count or resident is read here.
                // The cube follows the quad of the sky, which takes over the
                // layout and the buffer bound for it.
                Material::Expanse.bind(s)?;
                s.push(6, &[32, 0, vbo])?;
                let (first, count) = (pack::QUAD_BYTES / 32, EXPANSE_CORNERS);
                s.push(
                    8,
                    &[
                        first,
                        count,
                        4,
                        0,
                        EXPANSE_BLOCKS,
                        0,
                        0,
                        0,
                        0,
                        first,
                        first + count - 1,
                        0,
                    ],
                )?;
            }
        }
        s.push(2 | (3 << 8), &[READ])?;
        // Cull sky fragments behind opaque faces before shading clouds.
        if view.layer < 2 {
            Material::Sky.shade(s)?;
        } else {
            Material::Sky.bind(s)?;
            s.push(6, &[32, 0, vbo])?;
        }
        // Every sky declares a sampler. Keep a valid view even when the
        // non-day branch never reads it. Diffusion rebinds this slot.
        s.push(18, &[1, 0, super::SAMPLER])?;
        s.push(10, &[1, 0, super::BOOT_VIEW])?;
        if view.layer == 4 {
            // The ray lens is consumed by the vertex stage only. In the
            // day fragment stage use that slot for the cloud atlas, then
            // restore it. Virgl always uploads from constant zero.
            constants[14..18].copy_from_slice(&uniforms[16..20]);
            s.push(12, &constants[..22])?;
        }
        s.push(8, &[0, 6, 4, 0, 1, 0, 0, 0, 0, 0, 5, 0])?;
        if view.layer == 4 {
            constants[14..18].copy_from_slice(&view.camera[12..16]);
            s.push(12, &constants[..22])?;
        }
        if view.layer < 2 {
            Material::Surface.bind(s)?;
            for batch in batches {
                faces(s, batch.glass)?;
            }
            s.push(11, &[0])?;
        }
        if view.layer == 4 {
            Material::Shower.bind(s)?;
            instances(s, data.daylight.sparks, 32, 0, 6)?;
        } else {
            Material::Stroke.bind(s)?;
            for batch in batches {
                instances(s, batch.paths, 20, 0, 6)?;
            }
            Material::Light.bind(s)?;
            for batch in batches {
                instances(s, batch.dots, 12, 0, 6)?;
            }
            if let Some(routes) = traffic {
                Material::Traffic.bind(s)?;
                instances(s, routes, pack::ROUTE_STRIDE, 0, 6)?;
            }
        }
        area(s, [0.0625, 0.0625])?;
        s.push(2 | (3 << 8), &[WRITE])?;
        if view.layer == 4 {
            Material::Vermillion.bind(s)?;
            triangles(s, data.daylight.paper.base, data.daylight.paper.count)?;
        } else {
            Material::Paper.bind(s)?;
            triangles(s, pack::PAPER, pack::PAPER_VERTICES)?;
        }
        // The next draw can be a regular UI draw or a transition. Leave
        // the same bindings as the original composition context.
        s.push(2 | (2 << 8), &[super::RASTER])?;
        s.push(2 | (3 << 8), &[super::DSA])?;
        self.append_diffusion(s, view.layer == 2)?;
        s.push(2 | (5 << 8), &[super::ELEMENTS])?;
        for (stage, id) in super::SHADERS.into_iter().enumerate() {
            s.push(31, &[id, stage as u32])?;
        }
        s.push(5, &[1, 0, self.frame_target()])?;
        viewport(
            s,
            width * 0.5,
            height * 0.5,
            width * 0.5,
            height * 0.5,
            [0.5, 0.5],
        )?;
        Ok(())
    }
}

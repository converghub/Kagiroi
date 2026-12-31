//! Ordered shell brushes. The shell draws in shell-local pixels; a list
//! records them in device pixels, `density` to each of the shell's, so a
//! dense display gets the same layout with finer edges and glyphs set at
//! their device size. The four float4 attributes are consumed unchanged by
//! both GPU vertex formats.
use super::stamps::StampKey;
use super::{ShellLayoutV1, ShellRect, ShellSnapshotV1, alloc, paint, panels};
use crate::ui::text::vector::{self, VectorFace, VectorTextStyle};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

#[cfg(not(target_arch = "wasm32"))]
mod projection;
#[cfg(all(not(target_arch = "wasm32"), not(feature = "dawn-virgl")))]
#[path = "spatial/softsky.rs"]
mod softsky;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Brush {
    pub bounds: [f32; 4],
    pub geometry: [f32; 4],
    pub params: [f32; 4],
    pub color: [f32; 4],
}
const _: () = assert!(core::mem::size_of::<Brush>() == 64);
pub(super) const SOLID: u8 = 0;
pub(super) const ROUND: u8 = 1;
pub(super) const CIRCLE: u8 = 2;
pub(super) const GLOW: u8 = 3;
pub(super) const LINE: u8 = 4;
pub(super) const RING: u8 = 5;
pub(super) const GLYPH: u8 = 6;
pub(super) const IMAGE: u8 = 7;
/// A and B in geometry, C in params.yz. The fourth corner repeats C.
pub(super) const TRIANGLE: u8 = 8;

#[cfg(not(target_arch = "wasm32"))]
impl Brush {
    /// A diagonal connection across the city can have a screen-sized
    /// bounding box for very little ink. Supply its padded tangent to the
    /// native vertex shader. Keep bounds intact for the clipped round caps.
    fn fit_stroke(&mut self) {
        if self.params[0] != LINE as f32 {
            return;
        }
        let [x, y, x1, y1] = self.geometry;
        let (dx, dy) = (x1 - x, y1 - y);
        let pad = self.params[1] * 0.5 + 1.;
        if dx.abs().min(dy.abs()) <= pad * 2. {
            return;
        }
        let length = libm::sqrtf(dx * dx + dy * dy);
        // A clipped or almost horizontal stroke may already be cheaper.
        if (length + 2. * pad) * (2. * pad) < self.bounds[2] * self.bounds[3] {
            let scale = pad / length;
            self.params[2] = dx * scale;
            self.params[3] = dy * scale;
        }
    }
}

/// Width of the atlas of a list at density 1; a denser list has that many
/// times the width (`ShellDrawList::atlas_width`).
pub const INK_ATLAS_WIDTH: usize = 512;
const ATLAS_HEIGHT: usize = 400;
/// The densest list: three device pixels to each of the shell's.
pub const INK_MAX_DENSITY: u32 = 3;

/// The static prefix of a desk with nothing drawn into the sea. Its
/// brushes use device pixels, including fractional scale at the edges.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Sky {
    pixels: super::scale::Pixels,
    desk: super::home::ShellDeskV1,
    air: super::home::Air,
}

pub struct ShellDrawList {
    /// Size of the surface in the shell's pixels.
    pub width: usize,
    pub height: usize,
    /// Device pixels to each of the shell's, along one axis.
    density: u32,
    atlas_width: usize,
    strip_backdrop: bool,
    pub brushes: Vec<Brush>,
    sky: Option<(Sky, usize)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) projected: Option<(usize, usize, [i32; 4])>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) world: Option<super::spatial::WorldView>,
    /// The resident device already has every projected primitive. Leave
    /// only the resolve quad in the native list. CPU lists never set this.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resident_world: bool,
    /// Straight BGRA texels. Glyph alpha is independent of the text color.
    pub atlas: Vec<u32>,
    glyphs: BTreeMap<(VectorFace, char, u16), (usize, usize)>,
    /// Where the marks of one color are, by what they are of and how wide.
    stamps: BTreeMap<(StampKey, u16), (usize, usize)>,
    shelf: [usize; 3],
    /// Tiles placed in the atlas since it was empty.
    tiles: u32,
    /// The part of the surface brushes are recorded in, in the shell's
    /// pixels (`x0, y0, x1, y1`); the whole surface without one.
    clip: Option<[i32; 4]>,
    /// How strong everything recorded is, of 255: less for a piece that
    /// lets a little of what it lies over through.
    opacity: u8,
    valid: bool,
}
impl ShellDrawList {
    pub fn new(width: usize, height: usize) -> Self {
        Self::with_density(width, height, 1)
    }
    /// A list for a surface of `width` x `height` shell pixels shown with
    /// `density` device pixels to each (1 to `INK_MAX_DENSITY`).
    pub fn with_density(width: usize, height: usize, density: u32) -> Self {
        Self {
            width,
            height,
            density: density.clamp(1, INK_MAX_DENSITY),
            atlas_width: INK_ATLAS_WIDTH * density.clamp(1, INK_MAX_DENSITY) as usize,
            strip_backdrop: false,
            brushes: Vec::new(),
            sky: None,
            #[cfg(not(target_arch = "wasm32"))]
            projected: None,
            #[cfg(not(target_arch = "wasm32"))]
            world: None,
            #[cfg(not(target_arch = "wasm32"))]
            resident_world: false,
            atlas: Vec::new(),
            glyphs: BTreeMap::new(),
            stamps: BTreeMap::new(),
            shelf: [0; 3],
            tiles: 0,
            clip: None,
            opacity: 255,
            valid: true,
        }
    }
    /// Records what follows only inside `clip` (the whole surface for
    /// `None`), and returns the part in effect before. A shape is cut where
    /// it leaves the part; an image is cut on its right and bottom only.
    pub(super) fn set_clip(&mut self, clip: Option<ShellRect>) -> Option<ShellRect> {
        let before = self.clip.map(|[x0, y0, x1, y1]| ShellRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        });
        self.clip = clip.map(|r| [r.x, r.y, r.right(), r.bottom()]);
        before
    }
    /// Records what follows at `opacity` of 255, and returns the strength
    /// in effect before.
    pub(super) fn set_opacity(&mut self, opacity: u8) -> u8 {
        core::mem::replace(&mut self.opacity, opacity)
    }
    /// The part of the surface in the shell's pixels a brush may cover.
    pub(super) fn bounds_of(&self) -> [i32; 4] {
        let whole = [0, 0, self.width as i32, self.height as i32];
        match self.clip {
            Some([x0, y0, x1, y1]) => [
                x0.max(whole[0]),
                y0.max(whole[1]),
                x1.min(whole[2]),
                y1.min(whole[3]),
            ],
            None => whole,
        }
    }
    /// Takes over the atlas of `earlier`, a list of the same density, so
    /// that a frame after it places only the tiles it is the first to use
    /// and the earlier ones stay where they are. A list of another density
    /// is dropped. Returns whether the atlas was taken over.
    pub fn continue_atlas(&mut self, earlier: ShellDrawList) -> bool {
        if earlier.density != self.density
            || earlier.atlas_width != self.atlas_width
            || !earlier.valid
            || !self.glyphs.is_empty()
            || !self.stamps.is_empty()
        {
            return false;
        }
        self.atlas = earlier.atlas;
        self.glyphs = earlier.glyphs;
        self.stamps = earlier.stamps;
        self.shelf = earlier.shelf;
        self.tiles = earlier.tiles;
        true
    }
    /// After the native vertices have been copied, return the sky and
    /// its allocation for the next list. Keep no glyphs, wave or clock.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_sky(&mut self) -> Option<Self> {
        let (key, end) = self.sky.take()?;
        if !self.valid || end == 0 || end > self.brushes.len() {
            return None;
        }
        let mut next = Self::new(self.width, self.height);
        next.brushes = core::mem::take(&mut self.brushes);
        next.brushes.truncate(end);
        next.sky = Some((key, end));
        Some(next)
    }
    pub fn density(&self) -> u32 {
        self.density
    }
    /// Texels in a row of `atlas`.
    pub fn atlas_width(&self) -> usize {
        self.atlas_width
    }
    /// The most rows `atlas` grows to.
    pub fn atlas_max_rows(&self) -> usize {
        ATLAS_HEIGHT * self.density as usize
    }
    /// How many tiles the atlas holds; it only ever grows, so an unchanged
    /// count means unchanged texels.
    pub fn atlas_tiles(&self) -> u32 {
        self.tiles
    }
    /// The first row of the atlas a later tile can still change; the rows
    /// above it are final.
    pub fn atlas_open_row(&self) -> usize {
        self.shelf[1]
    }
    /// Records a brush whose `bounds` and `geometry` are in the shell's
    /// pixels, as every paint primitive gives them.
    pub(super) fn push(
        &mut self,
        bounds: ShellRect,
        mut geometry: [f32; 4],
        kind: u8,
        mut extra: [f32; 3],
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let [cx0, cy0, cx1, cy1] = self.bounds_of();
        let x0 = bounds.x.max(cx0);
        let y0 = bounds.y.max(cy0);
        let x1 = bounds.right().min(cx1);
        let y1 = bounds.bottom().min(cy1);
        if x0 >= x1 || y0 >= y1 || alpha <= 0. || !self.valid {
            return;
        }
        let alpha = alpha * f32::from(self.opacity) / 255.;
        let d = self.density as f32;
        if self.density > 1 {
            match kind {
                ROUND => {
                    geometry = geometry.map(|v| v * d);
                    extra[0] *= d;
                    // An outline stays one shell pixel wide.
                    if extra[1] == 2. {
                        extra[2] = d;
                    }
                }
                CIRCLE => {
                    // A dot on a whole pixel has that pixel's middle as its
                    // center; on the finer grid it is an ordinary disc there.
                    if extra[0] != 0. {
                        geometry[0] += 0.5;
                        geometry[1] += 0.5;
                        extra[0] = 0.;
                    }
                    for v in &mut geometry[..3] {
                        *v *= d;
                    }
                }
                GLOW => {
                    for v in &mut geometry[..3] {
                        *v *= d;
                    }
                    extra[0] *= d;
                    // It sways by rows of the shell's pixels.
                    extra[2] = d;
                }
                LINE => {
                    geometry = geometry.map(|v| v * d);
                    extra[0] *= d;
                }
                RING => geometry = geometry.map(|v| v * d),
                TRIANGLE => {
                    geometry = geometry.map(|v| v * d);
                    extra[0] *= d;
                    extra[1] *= d;
                }
                _ => {}
            }
        }
        self.record(
            [x0, y0, x1 - x0, y1 - y0].map(|v| v as f32 * d),
            geometry,
            kind,
            extra,
            rgb,
            alpha,
        );
    }

    /// Records a brush as it is: everything in device pixels.
    fn record(
        &mut self,
        bounds: [f32; 4],
        geometry: [f32; 4],
        kind: u8,
        extra: [f32; 3],
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if !self.valid {
            return;
        }
        if self.brushes.len() >= 50_000 || self.brushes.try_reserve(1).is_err() {
            self.valid = false;
            return;
        }
        self.brushes.push(Brush {
            bounds,
            geometry,
            params: [kind as f32, extra[0], extra[1], extra[2]],
            color: [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, alpha],
        });
    }

    fn tile(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        let width = self.atlas_width();
        if w == 0 || h == 0 || w > width {
            return None;
        }
        let [mut x, mut y, mut row_h] = self.shelf;
        if x + w > width {
            y += row_h;
            x = 0;
            row_h = 0;
        }
        let need = (y + h).checked_mul(width)?;
        if y + h > self.atlas_max_rows() {
            return None;
        }
        if need > self.atlas.len() {
            self.atlas.try_reserve(need - self.atlas.len()).ok()?;
            self.atlas.resize(need, 0);
        }
        self.shelf = [x + w, y, row_h.max(h)];
        self.tiles = self.tiles.wrapping_add(1);
        Some((x, y))
    }
    /// Records a mark of one color on the square `at`. `cover` gives how
    /// much of the ink each pixel takes at a number of pixels across.
    pub(super) fn stamp(
        &mut self,
        at: ShellRect,
        key: StampKey,
        ink: [u8; 3],
        cover: impl FnOnce(usize) -> Arc<[u8]>,
    ) {
        let d = self.density as i32;
        let [cx0, cy0, cx1, cy1] = self.bounds_of().map(|v| v * d);
        let (x, y, side) = (at.x * d, at.y * d, at.w * d);
        let (left, top) = (x.max(cx0), y.max(cy0));
        let (right, bottom) = ((x + side).min(cx1), (y + side).min(cy1));
        if left >= right || top >= bottom || !self.valid {
            return;
        }
        let key = (key, side as u16);
        let tile = if let Some(tile) = self.stamps.get(&key) {
            *tile
        } else {
            let across = side as usize;
            let Some(tile) = self.tile(across, across) else {
                self.valid = false;
                return;
            };
            let stride = self.atlas_width();
            for (line, row) in cover(across).chunks_exact(across).enumerate() {
                let to = (tile.1 + line) * stride + tile.0;
                for (texel, strength) in self.atlas[to..to + across].iter_mut().zip(row) {
                    *texel = u32::from(*strength) << 24 | 0xffffff;
                }
            }
            self.stamps.insert(key, tile);
            tile
        };
        self.record(
            [left, top, right - left, bottom - top].map(|v| v as f32),
            [
                (tile.0 as i32 + left - x) as f32,
                (tile.1 as i32 + top - y) as f32,
                0.,
                0.,
            ],
            GLYPH,
            [0.; 3],
            ink,
            f32::from(self.opacity),
        );
    }
    pub(super) fn text(
        &mut self,
        x: i32,
        y: i32,
        style: VectorTextStyle,
        text: &str,
        max_w: i32,
        top: i32,
        bottom: i32,
    ) -> i32 {
        // The line is set where the layout measured it, in the shell's
        // pixels; each glyph is rasterized at its device size.
        let d = self.density as i32;
        let [cx0, cy0, cx1, cy1] = self.bounds_of();
        let (start, top, bottom) = (x.max(cx0) * d, top.max(cy0) * d, bottom.min(cy1) * d);
        let (width, height) = (cx1 * d, cy1 * d);
        let opacity = f32::from(self.opacity);
        let atlas_width = self.atlas_width();
        vector::visit_glyphs_dense(
            self.width,
            self.height,
            x,
            y,
            style,
            text,
            max_w,
            self.density,
            |ch, gx, gy, g, clip_end| {
                let left = gx.max(start).max(0);
                let right = (gx + i32::from(g.w)).min(clip_end).min(width);
                let t = gy.max(top).max(0);
                let b = (gy + i32::from(g.h)).min(bottom).min(height);
                if left >= right || t >= b || !self.valid {
                    return;
                }
                let key = (style.face, ch, style.px.saturating_mul(d as u16));
                let tile = if let Some(pos) = self.glyphs.get(&key) {
                    *pos
                } else {
                    let Some(pos) = self.tile(g.w as usize, g.h as usize) else {
                        self.valid = false;
                        return;
                    };
                    for (line, mask) in g.coverage.chunks_exact(g.w as usize).enumerate() {
                        let dst = (pos.1 + line) * atlas_width + pos.0;
                        for (i, a) in mask.iter().enumerate() {
                            self.atlas[dst + i] = u32::from(*a) << 24 | 0xffffff;
                        }
                    }
                    self.glyphs.insert(key, pos);
                    pos
                };
                self.record(
                    [left, t, right - left, b - t].map(|v| v as f32),
                    [
                        (tile.0 as i32 + left - gx) as f32,
                        (tile.1 as i32 + t - gy) as f32,
                        0.,
                        0.,
                    ],
                    GLYPH,
                    [0.; 3],
                    style.color,
                    opacity,
                );
            },
        )
    }
    pub(super) fn backdrop(&mut self, side: usize, pixels: &[u8], mirror: bool) {
        // The native tile alone would take 128 of the 400 rows. Store
        // contiguous horizontal bands side by side. When both heights
        // divide evenly, floor(dy*side/H) is exactly the strip offset
        // plus floor(local_y*(side/8)/(H/8)), including boundary pixels.
        let bands = if self.strip_backdrop && side == 128 {
            8
        } else {
            1
        };
        let rows = side / bands;
        let height = self.height / bands;
        let Some((x, y)) = self.tile(side * bands, rows) else {
            self.valid = false;
            return;
        };
        let stride = self.atlas_width();
        for (band, texels) in pixels.chunks_exact(side * rows * 4).enumerate() {
            let u = x + band * side;
            for (n, p) in texels.chunks_exact(4).enumerate() {
                self.atlas[(y + n / side) * stride + u + n % side] =
                    u32::from_le_bytes(p.try_into().unwrap());
            }
            self.push(
                ShellRect {
                    x: 0,
                    y: (band * height) as i32,
                    w: self.width as i32,
                    h: height as i32,
                },
                [u as f32, y as f32, side as f32, rows as f32],
                IMAGE,
                [u8::from(mirror) as f32, 0., 0.],
                [255; 3],
                255.,
            );
        }
    }
    /// Browser transcript cells share the terminal's rasterizer. `dst` is
    /// the cell in the shell's pixels; `paint` fills its image, `stride`
    /// device pixels wide and `density` to each of the shell's. A tile
    /// placed for the same cell before is passed as `existing`.
    #[cfg(target_arch = "wasm32")]
    pub fn cell_image(
        &mut self,
        dst: ShellRect,
        existing: Option<(usize, usize)>,
        paint: impl FnOnce(&mut [u32], usize, usize),
    ) -> Option<(usize, usize)> {
        let d = self.density as usize;
        let (width, height) = (dst.w as usize * d, 16 * d);
        let tile = if let Some(tile) = existing {
            tile
        } else {
            if !matches!(dst.w, 8 | 16) || dst.h != 16 {
                return None;
            }
            let tile = self.tile(width, height)?;
            const SIDE: usize = 16 * INK_MAX_DENSITY as usize;
            let mut px = [0u32; SIDE * SIDE];
            let pixels = &mut px[..width * height];
            paint(pixels, width, d);
            let atlas_width = self.atlas_width();
            for (y, row) in pixels.chunks_exact(width).enumerate() {
                let at = (tile.1 + y) * atlas_width + tile.0;
                self.atlas[at..at + width].copy_from_slice(row);
            }
            tile
        };
        self.push(
            dst,
            [tile.0 as f32, tile.1 as f32, width as f32, height as f32],
            IMAGE,
            [0.; 3],
            [255; 3],
            255.,
        );
        self.valid.then_some(tile)
    }
    /// After the optional CPU reference has been drawn, insert the native
    /// resolve quad ahead of the contiguous 3D geometry. Its sampler has
    /// premultiplied coverage. UI and text remain in the original order.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn prepare_scene(&mut self, passage: bool) -> Option<[u32; 2]> {
        let (start, end, [left, top, right, bottom]) = self.projected.take()?;
        if self.density != 1
            || start > end
            || (start == end && !(self.resident_world && self.world.is_some()))
            || end > self.brushes.len()
            || right <= left
            || bottom <= top
            || self.brushes.len() + usize::from(passage) >= 50_000
        {
            return None;
        }
        self.brushes.try_reserve(1).ok()?;
        for brush in &mut self.brushes[start..end] {
            brush.fit_stroke();
        }
        self.brushes.insert(
            start,
            Brush {
                bounds: [left, top, right - left, bottom - top].map(|v| v as f32),
                geometry: [0.; 4],
                params: [9., 1., 0., 0.],
                color: [1.; 4],
            },
        );
        Some([start as u32 + 1, end as u32 + 1])
    }
    /// A native-only final quad. The second sampler holds the real desktop
    /// including its text grid. It is never part of a web or CPU brush list.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn passage_vertices(&self, strength: u32) -> Option<Vec<u8>> {
        if strength > 256 || self.brushes.len() >= 50_000 || self.density != 1 {
            return None;
        }
        let mut bytes = self.native_bytes(64)?;
        let mut overlay = [0f32; 16];
        overlay[2] = self.width as f32;
        overlay[3] = self.height as f32;
        overlay[8] = 9.; // Dawn shell fragment's desktop sampler
        overlay[15] = (256 - strength) as f32 / 256.;
        for v in overlay {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        Some(bytes)
    }
    pub fn native_vertices(&self) -> Option<Vec<u8>> {
        self.native_bytes(0)
    }
    fn native_bytes(&self, extra: usize) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(
                288usize
                    .checked_add(self.brush_bytes().len())?
                    .checked_add(extra)?,
            )
            .ok()?;
        super::grain_scene::instance_quad(&mut bytes);
        bytes.extend_from_slice(self.brush_bytes());
        Some(bytes)
    }
    pub fn brush_bytes(&self) -> &[u8] {
        // Brush has four arrays of initialized f32 and no padding.
        unsafe {
            core::slice::from_raw_parts(self.brushes.as_ptr().cast(), self.brushes.len() * 64)
        }
    }
}

pub fn shell_draw_list(
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    backdrop: Option<(usize, &[u8])>,
) -> Option<ShellDrawList> {
    shell_draw_list_at(
        layout,
        snapshot,
        backdrop,
        None,
        &[false; panels::REGION_COUNT],
        1000,
    )
}
pub fn shell_draw_list_at(
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    backdrop: Option<(usize, &[u8])>,
    previous: Option<&ShellSnapshotV1>,
    regions: &[bool; panels::REGION_COUNT],
    permille: u32,
) -> Option<ShellDrawList> {
    let w = usize::try_from(layout.w).ok()?;
    let h = usize::try_from(layout.h).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    shell_draw_list_onto(
        ShellDrawList::new(w, h),
        layout,
        snapshot,
        backdrop,
        ShellFrameMotion {
            previous,
            regions,
            permille,
        },
        None,
        |_| true,
    )
}

/// The frame of a change of values a list shows: `regions` are on their way
/// from `previous` and `permille` of it along (see `shell_draw_list_at`).
#[derive(Clone, Copy)]
pub struct ShellFrameMotion<'a> {
    pub previous: Option<&'a ShellSnapshotV1>,
    pub regions: &'a [bool; panels::REGION_COUNT],
    pub permille: u32,
}

impl ShellFrameMotion<'_> {
    /// Every value where it is.
    pub const REST: ShellFrameMotion<'static> = ShellFrameMotion {
        previous: None,
        regions: &[false; panels::REGION_COUNT],
        permille: 1000,
    };
}

/// Records a frame of the shell onto `scene`, an empty list of the layout's
/// size (which may continue an earlier atlas and be denser than the shell's
/// pixels). The dots that carry quantities go to `dots` instead of the
/// list when it is given (see `render_shell_values_without_dots`).
/// `work_area` records what the caller shows in the work area, such as the
/// terminal's text: it runs after the shell's own parts and before the
/// command palette, which lies over it, and ends the frame by returning
/// false.
pub fn shell_draw_list_onto(
    scene: ShellDrawList,
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    backdrop: Option<(usize, &[u8])>,
    motion: ShellFrameMotion<'_>,
    dots: Option<&mut Vec<super::ShellDotV1>>,
    work_area: impl FnOnce(&mut ShellDrawList) -> bool,
) -> Option<ShellDrawList> {
    record(
        scene, layout, snapshot, backdrop, motion, dots, None, None, work_area,
    )
}

/// Records the frame a stage made (`ShellStageV1::advance`) onto `scene`:
/// the shell in the frame's layout with its values where they are on their
/// way, what `work_area` shows, then the window that gathers or comes
/// apart, what the pointer carries (`carried`: how far it moved since the
/// press; see `carry`), and the palette over everything.
pub fn shell_draw_stage_frame(
    scene: ShellDrawList,
    frame: &super::ShellStageFrameV1,
    carried: Option<(i32, i32)>,
    work_area: impl FnOnce(&mut ShellDrawList) -> bool,
) -> Option<ShellDrawList> {
    record(
        scene,
        &frame.layout,
        &frame.snapshot,
        None,
        frame.motion(),
        None,
        frame.fx.as_ref().map(|fx| (fx, frame.now_ms)),
        carried,
        work_area,
    )
}

/// Records a window as it stands at rest onto `scene`: what an effect
/// gathers into. `fx` gives its place, title and look.
pub fn shell_draw_window(
    scene: &mut ShellDrawList,
    theme: super::ShellThemeV1,
    fx: &super::ShellFxV1,
) {
    let (w, h) = (scene.width, scene.height);
    let mut surface = paint::Surface {
        buf: &mut [],
        w,
        h,
        th: theme,
        dots: None,
        scene: Some(scene),
        map: None,
        clip: None,
    };
    super::fx::draw_window(&mut surface, fx);
}

#[allow(clippy::too_many_arguments)]
fn record(
    mut scene: ShellDrawList,
    layout: &ShellLayoutV1,
    snapshot: &ShellSnapshotV1,
    backdrop: Option<(usize, &[u8])>,
    motion: ShellFrameMotion<'_>,
    dots: Option<&mut Vec<super::ShellDotV1>>,
    fx: Option<(&super::ShellFxV1, u64)>,
    carried: Option<(i32, i32)>,
    work_area: impl FnOnce(&mut ShellDrawList) -> bool,
) -> Option<ShellDrawList> {
    let (w, h) = (scene.width, scene.height);
    if w == 0 || h == 0 || layout.w != w as i32 || layout.h != h as i32 {
        return None;
    }
    // Native layouts carry unit places behind the physical rectangles.
    // Web density already scales its own brushes and must not stack with this.
    let pixels = layout.pixels();
    let map = (!pixels.is_one()).then_some(pixels);
    if map.is_some() {
        if scene.density != 1 || !scene.atlas.is_empty() {
            return None;
        }
        // At 2x a glyph occupies four times the area. Keep the device's
        // fixed 400-row limit and use more of the existing image width.
        scene.atlas_width = w.clamp(INK_ATLAS_WIDTH, INK_ATLAS_WIDTH * 4);
    }
    // The low Daybreak tier uses 322 rows for three sky strips. Even
    // at unit scale, pack the window labels across the available width
    // instead of losing the environment after 78 rows of 512 texels.
    // An existing atlas already has glyph coordinates and cannot move.
    #[cfg(not(target_arch = "wasm32"))]
    if snapshot.ui.view == super::ShellViewV1::City
        && snapshot.ui.spatial.world == super::spatial::World::Daybreak
        && scene.density == 1
        && scene.atlas.is_empty()
    {
        scene.atlas_width = w.clamp(INK_ATLAS_WIDTH, INK_ATLAS_WIDTH * 4);
        scene.strip_backdrop = (1152..1920).contains(&w) && h.is_multiple_of(8) && map.is_none();
    }
    let layout = &layout.in_units();
    let (w, h) = (layout.w as usize, layout.h as usize);
    // draw_base on the open sea emits only solid bands and circles. A
    // sheet, a separate dots stream or a list with existing tiles needs
    // its normal recording pass. Only the native ink owner returns a sky.
    let sky = layout
        .desk
        .filter(|_| {
            layout.sea_lies_open()
                && !layout.cinema
                && dots.is_none()
                && !scene.strip_backdrop
                && scene.density == 1
                && scene.tiles == 0
                && scene.clip.is_none()
                && scene.opacity == 255
        })
        .map(|desk| Sky {
            pixels,
            desk,
            air: super::home::Air::of(layout),
        });
    if let Some((old, end)) = scene.sky
        && (Some(old) != sky || end != scene.brushes.len())
    {
        scene.brushes.clear();
        scene.sky = None;
    }
    let reuse = scene.sky.is_some();
    let empty = scene.brushes.is_empty();
    {
        let mut surface = paint::Surface {
            buf: &mut [],
            w,
            h,
            th: layout.theme,
            dots,
            scene: Some(&mut scene),
            map,
            clip: None,
        };
        if !reuse {
            panels::draw_base(&mut surface, layout, backdrop);
            if empty
                && let Some(key) = sky
                && let Some(list) = surface.scene.as_mut()
                && list.valid
                && list.tiles == 0
            {
                list.sky = Some((key, list.brushes.len()));
            }
        }
        for region in 0..panels::REGION_COUNT {
            let step = if motion.regions[region] {
                panels::Motion {
                    prev: motion.previous,
                    t: motion.permille.min(1000) as f32 / 1000.,
                }
            } else {
                panels::Motion::NONE
            };
            super::draw_region(&mut surface, layout, region, snapshot, step);
        }
    }
    if !work_area(&mut scene) {
        return None;
    }
    let mut surface = paint::Surface {
        buf: &mut [],
        w,
        h,
        th: layout.theme,
        dots: None,
        scene: Some(&mut scene),
        map,
        clip: None,
    };
    if let Some((fx, now_ms)) = fx {
        super::fx::draw(&mut surface, fx, now_ms);
    }
    if let Some(moved) = carried {
        super::carry::draw(&mut surface, layout, snapshot, moved);
    }
    super::palette::draw(&mut surface, layout, snapshot);
    scene.valid.then_some(scene)
}

/// Records the table the boot scene shows at `frame` onto `scene`, an
/// empty list of the surface's size: what `render_shell_boot_frame` paints
/// in full.
pub fn shell_boot_draw_list(
    mut scene: ShellDrawList,
    frame: &super::ShellBootFrameV1,
) -> Option<ShellDrawList> {
    let (w, h) = (scene.width, scene.height);
    if w == 0 || h == 0 {
        return None;
    }
    let mut surface = paint::Surface {
        buf: &mut [],
        w,
        h,
        th: super::boot::THEME,
        dots: None,
        scene: Some(&mut scene),
        map: None,
        clip: None,
    };
    super::boot::draw_frame(&mut surface, frame, true);
    scene.valid.then_some(scene)
}

impl ShellDrawList {
    /// The first Ink readback deliberately uses the fixed one-sample
    /// pipeline. Replay those exact brushes at the same sample positions.
    /// Product frames keep their independent multisample path.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn render_ink_reference(
        &mut self,
        dst: &mut [u32],
        theme: super::ShellThemeV1,
    ) -> bool {
        let projected = self.projected.take();
        let result = self.render_cpu(dst, theme);
        self.projected = projected;
        result
    }
    /// Execute the same ordered records with Dawn's reference pixel kernels.
    pub fn render_cpu(&self, dst: &mut [u32], theme: super::ShellThemeV1) -> bool {
        self.render_region(
            dst,
            theme,
            ShellRect {
                x: 0,
                y: 0,
                w: self.width as i32,
                h: self.height as i32,
            },
        )
    }
    pub fn render_region(
        &self,
        dst: &mut [u32],
        theme: super::ShellThemeV1,
        view: ShellRect,
    ) -> bool {
        // The pixel kernels below are the reference for a list recorded in
        // the shell's own pixels; a denser one is only ever drawn by a GPU.
        if self.density != 1
            || view.is_empty()
            || (view.w as usize)
                .checked_mul(view.h as usize)
                .is_none_or(|n| n > dst.len())
        {
            return false;
        }
        let mut surface = paint::Surface {
            buf: dst,
            w: view.w as usize,
            h: view.h as usize,
            th: theme,
            dots: None,
            scene: None,
            map: None,
            clip: None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let mut skip = 0;
        for (_index, b) in self.brushes.iter().enumerate() {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if _index < skip {
                    continue;
                }
                #[cfg(not(feature = "dawn-virgl"))]
                self.replay_sky(_index, &mut surface, view);
                if let Some((start, end, [x, y, r, bottom])) = self.projected
                    && start == _index
                    && end > start
                    && end <= self.brushes.len()
                    && projection::resolve(
                        &mut surface,
                        &self.brushes[start..end],
                        view,
                        ShellRect {
                            x,
                            y,
                            w: r - x,
                            h: bottom - y,
                        },
                    )
                {
                    skip = end;
                    continue;
                }
            }
            let rect = |v: [f32; 4]| ShellRect {
                x: v[0] as i32 - view.x,
                y: v[1] as i32 - view.y,
                w: v[2] as i32,
                h: v[3] as i32,
            };
            let bounds = rect(b.bounds);
            if bounds.x >= view.w
                || bounds.y >= view.h
                || bounds.right() <= 0
                || bounds.bottom() <= 0
            {
                continue;
            }
            let [ox, oy, z, t] = b.geometry;
            let (x, y) = (ox - view.x as f32, oy - view.y as f32);
            let [r, g, blue, a] = b.color;
            let rgb = [r as u8, g as u8, blue as u8];
            let alpha = a as u8;
            surface.clip = Some(bounds);
            match b.params[0] as u8 {
                SOLID => paint::blend_rect(&mut surface, bounds, rgb, alpha),
                TRIANGLE => paint::triangle(
                    &mut surface,
                    [
                        [x, y],
                        [z - view.x as f32, t - view.y as f32],
                        [b.params[1] - view.x as f32, b.params[2] - view.y as f32],
                    ],
                    rgb,
                    alpha,
                ),
                ROUND => match b.params[2] as u8 {
                    1 => paint::fill_round_top(
                        &mut surface,
                        rect(b.geometry),
                        b.params[1] as i32,
                        rgb,
                    ),
                    2 => paint::stroke_round_rect(
                        &mut surface,
                        rect(b.geometry),
                        b.params[1] as i32,
                        rgb,
                        alpha,
                    ),
                    _ => paint::fill_round_rect(
                        &mut surface,
                        rect(b.geometry),
                        b.params[1] as i32,
                        rgb,
                        alpha,
                    ),
                },
                CIRCLE if b.params[1] != 0. => {
                    super::dots::dot(&mut surface, x, y, z, rgb, a / 255.)
                }
                CIRCLE => paint::fill_circle(&mut surface, x, y, z, rgb, alpha),
                GLOW => paint::radial_glow(
                    &mut surface,
                    bounds,
                    x,
                    y,
                    z,
                    rgb,
                    alpha,
                    (b.params[1], b.params[2] + view.y as f32 * 0.11),
                ),
                LINE => paint::line(
                    &mut surface,
                    (x, y),
                    (z - view.x as f32, t - view.y as f32),
                    b.params[1],
                    rgb,
                    alpha,
                ),
                RING if b.params[1] != 0. => paint::stroke_upper_arc(&mut surface, x, y, z, t, rgb),
                RING => paint::ring(&mut surface, x, y, z, t, rgb, alpha),
                kind @ (GLYPH | IMAGE) => {
                    for dy in (-bounds.y).max(0)..bounds.h.min(view.h - bounds.y) {
                        for dx in (-bounds.x).max(0)..bounds.w.min(view.w - bounds.x) {
                            let (u, v) = if kind == GLYPH {
                                (dx, dy)
                            } else {
                                let dx = if b.params[1] != 0. {
                                    bounds.w - 1 - dx
                                } else {
                                    dx
                                };
                                (dx * z as i32 / bounds.w, dy * t as i32 / bounds.h)
                            };
                            let sample = self.atlas[(oy as usize + v as usize) * self.atlas_width
                                + ox as usize
                                + u as usize];
                            if kind == GLYPH {
                                paint::blend_px(
                                    &mut surface,
                                    bounds.x + dx,
                                    bounds.y + dy,
                                    rgb,
                                    (sample >> 24) * u32::from(alpha) / 255,
                                );
                            } else {
                                surface.buf[(bounds.y + dy) as usize * view.w as usize
                                    + (bounds.x + dx) as usize] = sample;
                            }
                        }
                    }
                }
                _ => return false,
            }
        }
        #[cfg(all(not(target_arch = "wasm32"), not(feature = "dawn-virgl")))]
        self.replay_sky(self.brushes.len(), &mut surface, view);
        true
    }
}

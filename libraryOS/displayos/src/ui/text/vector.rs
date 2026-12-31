// Proportional, anti-aliased UI text for product surfaces.
//
// Glyphs come from the embedded faces (`VectorFace`; all SIL OFL 1.1, see
// `assets/fonts/OFL.txt`, `Inter-LICENSE.txt` and `FiraMono-LICENSE.txt`)
// and are rasterized once per (face, char, pixel size) into a coverage
// cache, so steady-state drawing is a table lookup plus an alpha blend even
// on unoptimized builds. A character a face does not have is taken from the
// Japanese face behind them all (Noto Sans JP Regular,
// `NotoSansJP-LICENSE.txt`), then from another of these faces, each set at
// the same em size, and only after that from the 16 px bitmap. The
// terminal's cells are set in the monospace
// face too (`draw_terminal_cell`), so the console reads as part of the
// same UI; the bitmap face remains for what that face does not have and
// for the framebuffer's own diagnostic console.

extern crate alloc;

#[path = "japanese.rs"]
mod japanese;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use spin::{Once, RwLock};

/// A typeface the product UI can be set in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum VectorFace {
    /// Cantarell Regular: humanist, the face the UI was drawn for.
    #[default]
    Cantarell,
    /// Inter Regular: a neutral grotesque made for screens.
    Inter,
    /// Fira Mono Medium: every glyph the same width.
    FiraMono,
}

impl VectorFace {
    pub const ALL: [Self; 3] = [Self::Cantarell, Self::Inter, Self::FiraMono];

    const fn index(self) -> usize {
        match self {
            Self::Cantarell => 0,
            Self::Inter => 1,
            Self::FiraMono => 2,
        }
    }

    fn data(self) -> &'static [u8] {
        match self {
            Self::Cantarell => include_bytes!("../../../assets/fonts/Cantarell-Regular.ttf"),
            Self::Inter => include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
            Self::FiraMono => include_bytes!("../../../assets/fonts/FiraMono-Medium.ttf"),
        }
    }
}

static FONTS: [Once<Option<FontRef<'static>>>; 3] = [Once::new(), Once::new(), Once::new()];
/// The face behind every UI face, for what they do not have: kana, kanji
/// and the full-width forms.
static JAPANESE: Once<Option<FontRef<'static>>> = Once::new();

#[cfg(not(target_arch = "wasm32"))]
fn japanese_font() -> Option<&'static FontRef<'static>> {
    JAPANESE
        .call_once(|| {
            FontRef::try_from_slice(include_bytes!(
                "../../../assets/fonts/NotoSansJP-Regular.otf"
            ))
            .ok()
        })
        .as_ref()
}
#[cfg(target_arch = "wasm32")]
static OUTLINE_NEEDED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(target_arch = "wasm32")]
fn japanese_font() -> Option<&'static FontRef<'static>> {
    let font = JAPANESE.get().and_then(Option::as_ref);
    if font.is_none() {
        OUTLINE_NEEDED.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    font
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn needs_outline() -> bool {
    OUTLINE_NEEDED.load(core::sync::atomic::Ordering::Relaxed)
}

/// The worker installs the original packaged face after the first missing
/// UI glyph. Terminals use their native Japanese bitmap independently.
#[cfg(target_arch = "wasm32")]
pub(crate) fn install_outline(bytes: Vec<u8>) -> bool {
    static BYTES: Once<Vec<u8>> = Once::new();
    if JAPANESE.get().is_none() {
        if FontRef::try_from_slice(&bytes).is_err() {
            return false;
        }
        let data = BYTES.call_once(|| bytes);
        JAPANESE.call_once(|| FontRef::try_from_slice(data).ok());
        GLYPHS.write().clear();
    }
    OUTLINE_NEEDED.store(false, core::sync::atomic::Ordering::Relaxed);
    JAPANESE.get().and_then(Option::as_ref).is_some()
}
static GLYPHS: RwLock<BTreeMap<(VectorFace, char, u16), GlyphBitmap>> =
    RwLock::new(BTreeMap::new());

/// Upper bound on cached glyph bitmaps. The UI uses a handful of sizes of
/// Latin text and whatever Japanese its titles and notices hold, so this is
/// not reached in ordinary use and only guards memory.
const GLYPH_CACHE_CAP: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorWeight {
    Regular,
    /// Faux semibold: the regular face stamped twice, 1px apart.
    Semibold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VectorTextStyle {
    pub px: u16,
    pub color: [u8; 3],
    pub weight: VectorWeight,
    /// Extra advance per glyph in pixels (letter spacing for small caps).
    pub tracking: i8,
    pub face: VectorFace,
}

impl VectorTextStyle {
    pub const fn new(px: u16, color: [u8; 3]) -> Self {
        Self {
            px,
            color,
            weight: VectorWeight::Regular,
            tracking: 0,
            face: VectorFace::Cantarell,
        }
    }

    pub const fn face(mut self, face: VectorFace) -> Self {
        self.face = face;
        self
    }

    pub const fn semibold(mut self) -> Self {
        self.weight = VectorWeight::Semibold;
        self
    }

    pub const fn tracking(mut self, px: i8) -> Self {
        self.tracking = px;
        self
    }
}

#[derive(Clone)]
pub(crate) struct GlyphBitmap {
    /// Offset of the bitmap's top-left from the pen position on the baseline.
    left: i16,
    top: i16,
    pub(crate) w: u16,
    pub(crate) h: u16,
    /// Horizontal advance in 1/64 px.
    advance_q6: i32,
    pub(crate) coverage: Vec<u8>,
}

fn font(face: VectorFace) -> Option<&'static FontRef<'static>> {
    FONTS[face.index()]
        .call_once(|| FontRef::try_from_slice(face.data()).ok())
        .as_ref()
}

/// The outline of `id` in `font` at `scale` as a coverage bitmap.
fn outline_bitmap(font: &FontRef<'static>, id: ab_glyph::GlyphId, scale: PxScale) -> GlyphBitmap {
    let advance_q6 = (font.as_scaled(scale).h_advance(id) * 64.0) as i32;
    let glyph = id.with_scale_and_position(scale, point(0.0, 0.0));
    let Some(outline) = font.outline_glyph(glyph) else {
        return GlyphBitmap {
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            advance_q6,
            coverage: Vec::new(),
        };
    };
    let bounds = outline.px_bounds();
    let w = (bounds.max.x - bounds.min.x).max(0.0) as u16;
    let h = (bounds.max.y - bounds.min.y).max(0.0) as u16;
    let mut coverage = Vec::new();
    if coverage.try_reserve_exact(w as usize * h as usize).is_ok() {
        coverage.resize(w as usize * h as usize, 0u8);
        outline.draw(|x, y, c| {
            let idx = y as usize * w as usize + x as usize;
            if let Some(slot) = coverage.get_mut(idx) {
                *slot = (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        });
    }
    GlyphBitmap {
        left: bounds.min.x as i16,
        top: bounds.min.y as i16,
        w,
        h,
        advance_q6,
        coverage,
    }
}

/// `ch` from the Japanese face, sized so that its em square is the em
/// square of `font` at `px`: the two faces then read as one size on one
/// baseline. `None` when that face does not have the character either.
fn japanese_bitmap(font: &FontRef<'static>, ch: char, px: u16) -> Option<GlyphBitmap> {
    let japanese = japanese_font()?;
    let id = japanese.glyph_id(ch);
    if id.0 == 0 {
        return None;
    }
    // A pixel scale is the height from ascent to descent, which differs
    // between the faces; the em size is what has to agree.
    let em_px = px as f32 * font.units_per_em()? / font.height_unscaled();
    let scale = PxScale::from(em_px * japanese.height_unscaled() / japanese.units_per_em()?);
    Some(outline_bitmap(japanese, id, scale))
}

/// `ch` from another face of the interface, at the same em size: a few signs
/// (a cross, a key's mark) only one of them has.
fn other_bitmap(font: &FontRef<'static>, ch: char, px: u16) -> Option<GlyphBitmap> {
    let em_px = px as f32 * font.units_per_em()? / font.height_unscaled();
    [VectorFace::Inter, VectorFace::FiraMono]
        .into_iter()
        .filter_map(self::font)
        .find_map(|other| {
            let id = other.glyph_id(ch);
            let scale = PxScale::from(em_px * other.height_unscaled() / other.units_per_em()?);
            (id.0 != 0).then(|| outline_bitmap(other, id, scale))
        })
}

fn rasterize(font: &FontRef<'static>, ch: char, px: u16) -> GlyphBitmap {
    let scale = PxScale::from(px as f32);
    let scaled = font.as_scaled(scale);
    let id = font.glyph_id(ch);
    if id.0 == 0
        && let Some(bitmap) = japanese_bitmap(font, ch, px).or_else(|| other_bitmap(font, ch, px))
    {
        return bitmap;
    }
    if id.0 == 0
        && let Some(glyph) = japanese::Glyph::get(ch)
    {
        let h = usize::from(px.clamp(1, 128));
        let w = (glyph.width() * h / 16).max(1);
        let coverage = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| glyph.alpha(x, y, w, h))
            .collect();
        return GlyphBitmap {
            left: 0,
            top: -(scaled.ascent() as i16),
            w: w as u16,
            h: h as u16,
            advance_q6: w as i32 * 64,
            coverage,
        };
    }
    outline_bitmap(font, id, scale)
}

/// Runs `f` with the cached bitmap for `ch` of `face` at `px`, rasterizing
/// on first use.
fn with_glyph<R>(
    face: VectorFace,
    ch: char,
    px: u16,
    f: impl FnOnce(&GlyphBitmap) -> R,
) -> Option<R> {
    let font = font(face)?;
    let key = (face, ch, px);
    {
        let cache = GLYPHS.read();
        if let Some(glyph) = cache.get(&key) {
            return Some(f(glyph));
        }
    }
    // Recheck under the exclusive lock. Another reader may have filled
    // this slot while we waited, even when the map is now at capacity.
    let mut cache = GLYPHS.write();
    if cache.len() >= GLYPH_CACHE_CAP && !cache.contains_key(&key) {
        cache.clear();
    }
    Some(f(cache
        .entry(key)
        .or_insert_with(|| rasterize(font, ch, px))))
}

/// (ascent, descent) in whole pixels for a line of the default face at
/// `px`; descent is negative.
pub fn line_metrics(px: u16) -> (i32, i32) {
    line_metrics_of(VectorFace::Cantarell, px)
}

/// `line_metrics` for a line set in `face`.
pub fn line_metrics_of(face: VectorFace, px: u16) -> (i32, i32) {
    let Some(font) = font(face) else {
        return (px as i32, 0);
    };
    let scaled = font.as_scaled(PxScale::from(px as f32));
    (scaled.ascent() as i32 + 1, scaled.descent() as i32)
}

/// Distance from the top of the line box to the vertical middle of the
/// capitals of `face` at `px`: what to subtract from a center line to place
/// text on it by eye.
pub fn cap_middle(face: VectorFace, px: u16) -> i32 {
    let (ascent, _) = line_metrics_of(face, px);
    // `top` is the offset of the bitmap's top from the baseline, negative
    // above it, so a capital's height is its negation.
    let cap = with_glyph(face, 'H', px, |g| -i32::from(g.top)).unwrap_or(px as i32 * 7 / 10);
    ascent - cap / 2
}

/// Rendered width of `text` in pixels.
pub fn measure(text: &str, style: VectorTextStyle) -> i32 {
    let mut pen_q6 = 0i32;
    let mut glyphs = 0i32;
    for ch in text.chars() {
        if let Some(adv) = with_glyph(style.face, ch, style.px, |g| g.advance_q6) {
            pen_q6 += adv;
            glyphs += 1;
        }
    }
    let bold = if style.weight == VectorWeight::Semibold {
        1
    } else {
        0
    };
    (pen_q6 + 63) / 64 + glyphs.saturating_sub(1) * style.tracking as i32 + bold
}

/// How far `draw_text` moves on after `ch`, in 1/64 pixels.
pub fn advance_q6(ch: char, face: VectorFace, px: u16) -> i32 {
    with_glyph(face, ch, px, |g| g.advance_q6).unwrap_or(0)
}

/// Horizontal offset from the start of `text` at which `draw_text` places
/// the glyph at char index `index`.
pub fn pen_offset(text: &str, style: VectorTextStyle, index: usize) -> i32 {
    let mut pen_q6 = 0i32;
    for ch in text.chars().take(index) {
        if let Some(adv) = with_glyph(style.face, ch, style.px, |g| g.advance_q6) {
            pen_q6 += adv + style.tracking as i32 * 64;
        }
    }
    pen_q6 / 64
}

/// Size of terminal text, as the height from ascent to descent like every
/// size here: Fira Mono at a 13⅓ px em. Its advance is 8 px, so a glyph
/// sits in the terminal's 9 x 16 cell with a pixel to spare, and its line
/// is exactly the cell's height. The capitals are as tall as those of the
/// UI's 13 px text.
pub const TERMINAL_PX: u16 = 16;

/// The size terminal text is set at when four of the terminal's own pixels
/// take `quarters` device pixels: `TERMINAL_PX` at 4, and in proportion on a
/// display with a scale, so that the line stays exactly the cell's height.
pub const fn terminal_px(quarters: usize) -> u16 {
    let quarters = if quarters < 4 {
        4
    } else if quarters > 32 {
        32
    } else {
        quarters
    };
    (TERMINAL_PX as usize * quarters / 4) as u16
}

/// Draws `ch` into one terminal cell of `w` x `h` pixels whose top left is
/// (`x`, `y`): the cell is filled with `bg` and the glyph is set in the
/// monospace face, centered on the cell and on a baseline at the face's
/// ascent, clipped to the cell so that it never reaches a neighbor. The
/// glyph's size follows the cell: `TERMINAL_PX` in the terminal's 16 pixel
/// tall cell, and as much larger as a taller cell is. False, with nothing
/// drawn, when that face has no glyph for `ch`; the caller then draws it
/// from another face. A cell outside `buf` draws nothing and counts as drawn.
pub fn draw_terminal_cell(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    draw_terminal_cell_px(buf, stride, at, cell, terminal_px(cell.1 / 4), fg, bg, ch)
}

/// `draw_terminal_cell` for a cell given in device pixels, `density` of
/// them to each pixel the terminal measures in: the glyph is set at
/// `density` times `TERMINAL_PX`.
pub fn draw_terminal_cell_dense(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    density: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    draw_terminal_cell_px(
        buf,
        stride,
        at,
        cell,
        terminal_px(density.clamp(1, 8) * 4),
        fg,
        bg,
        ch,
    )
}

/// `draw_terminal_cell` with the glyph set at `px`.
pub fn draw_terminal_cell_px(
    buf: &mut [u32],
    stride: usize,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    px: u16,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    let face = VectorFace::FiraMono;
    let Some(font) = font(face) else {
        return false;
    };
    if font.glyph_id(ch).0 == 0 {
        return false;
    }
    let fits = w > 0
        && h > 0
        && x.checked_add(w).is_some_and(|right| right <= stride)
        && y.checked_add(h)
            .and_then(|bottom| bottom.checked_mul(stride))
            .is_some_and(|end| end <= buf.len());
    if !fits {
        return true;
    }
    let ground = 0xFF00_0000 | (bg[0] as u32) << 16 | (bg[1] as u32) << 8 | bg[2] as u32;
    for row in y..y + h {
        buf[row * stride + x..][..w].fill(ground);
    }
    let ascent = font.as_scaled(PxScale::from(px as f32)).ascent();
    let baseline = y as i32 + (ascent + 0.5) as i32;
    let (left, right, top, bottom) = (x as i32, (x + w) as i32, y as i32, (y + h) as i32);
    with_glyph(face, ch, px, |g| {
        let pen = left + (w as i32 * 64 - g.advance_q6).max(0) / 128;
        let (gx, gy) = (pen + g.left as i32, baseline + g.top as i32);
        for row in 0..g.h as i32 {
            let py = gy + row;
            if py < top || py >= bottom {
                continue;
            }
            let src = &g.coverage[row as usize * g.w as usize..][..g.w as usize];
            for (col, &a) in src.iter().enumerate() {
                let px = gx + col as i32;
                if a == 0 || px < left || px >= right {
                    continue;
                }
                buf[py as usize * stride + px as usize] = blend(ground, fg, a as u32);
            }
        }
    });
    true
}

/// Draws `ch`, a character the monospace face lacks, from the Japanese
/// outlines into a terminal cell of `w` x `h` device pixels (one or two
/// columns wide), `density` to each pixel the terminal measures in. False,
/// with nothing drawn, when the outlines are not there or have no such
/// glyph; the caller then enlarges the terminal's bitmap. Asking marks the
/// outlines as wanted where they are loaded on demand.
pub fn draw_terminal_wide_cell_dense(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    density: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    draw_terminal_wide_cell_px(
        buf,
        stride,
        at,
        cell,
        terminal_px(density.clamp(1, 8) * 4),
        fg,
        bg,
        ch,
    )
}

/// `draw_terminal_wide_cell_dense` with the glyph set at `px`.
pub fn draw_terminal_wide_cell_px(
    buf: &mut [u32],
    stride: usize,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    px: u16,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    let face = VectorFace::FiraMono;
    let (Some(font), Some(japanese)) = (font(face), japanese_font()) else {
        return false;
    };
    if japanese.glyph_id(ch).0 == 0 {
        return false;
    }
    let fits = w > 0
        && h > 0
        && x.checked_add(w).is_some_and(|right| right <= stride)
        && y.checked_add(h)
            .and_then(|bottom| bottom.checked_mul(stride))
            .is_some_and(|end| end <= buf.len());
    if !fits {
        return true;
    }
    let ground = 0xFF00_0000 | (bg[0] as u32) << 16 | (bg[1] as u32) << 8 | bg[2] as u32;
    for row in y..y + h {
        buf[row * stride + x..][..w].fill(ground);
    }
    let ascent = font.as_scaled(PxScale::from(px as f32)).ascent();
    let baseline = y as i32 + (ascent + 0.5) as i32;
    let (left, right, top, bottom) = (x as i32, (x + w) as i32, y as i32, (y + h) as i32);
    with_glyph(face, ch, px, |g| {
        let pen = left + (w as i32 * 64 - g.advance_q6).max(0) / 128;
        let (gx, gy) = (pen + g.left as i32, baseline + g.top as i32);
        for row in 0..g.h as i32 {
            let py = gy + row;
            if py < top || py >= bottom {
                continue;
            }
            let src = &g.coverage[row as usize * g.w as usize..][..g.w as usize];
            for (col, &a) in src.iter().enumerate() {
                let px = gx + col as i32;
                if a == 0 || px < left || px >= right {
                    continue;
                }
                buf[py as usize * stride + px as usize] = blend(ground, fg, a as u32);
            }
        }
    })
    .is_some()
}

#[inline]
fn blend(dst: u32, color: [u8; 3], alpha: u32) -> u32 {
    let inv = 255 - alpha;
    let r = (((dst >> 16) & 0xFF) * inv + color[0] as u32 * alpha + 127) / 255;
    let g = (((dst >> 8) & 0xFF) * inv + color[1] as u32 * alpha + 127) / 255;
    let b = ((dst & 0xFF) * inv + color[2] as u32 * alpha + 127) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// Draws `text` with its line box top at `y_top`, clipped to `[x, x + max_w)`
/// and the buffer. Returns the advance consumed.
pub fn draw_text(
    buf: &mut [u32],
    stride: usize,
    surface_h: usize,
    x: i32,
    y_top: i32,
    style: VectorTextStyle,
    text: &str,
    max_w: i32,
) -> i32 {
    visit_glyphs(
        stride,
        surface_h,
        x,
        y_top,
        style,
        text,
        max_w,
        |_, gx0, gy0, g, clip_x1| {
            for row in 0..g.h as i32 {
                let py = gy0 + row;
                if py < 0 || py >= surface_h as i32 {
                    continue;
                }
                let src = &g.coverage[row as usize * g.w as usize..][..g.w as usize];
                let dst_row = py as usize * stride;
                for (col, &a) in src.iter().enumerate() {
                    if a == 0 {
                        continue;
                    }
                    let px = gx0 + col as i32;
                    if px < x.max(0) || px >= clip_x1 {
                        continue;
                    }
                    let idx = dst_row + px as usize;
                    if let Some(slot) = buf.get_mut(idx) {
                        *slot = blend(*slot, style.color, a as u32);
                    }
                }
            }
        },
    )
}

/// `visit_glyphs` for a surface with `density` device pixels to each pixel
/// the line is laid out in. The pen advances as it does at density 1, so
/// the line takes the room `measure` gives it, and stands at the device
/// pixel that position falls on; each glyph is rasterized at `density`
/// times its size. `emit` gets device coordinates, and the faux semibold is
/// as many device pixels wide as it is at density 1. Returns the advance in
/// layout pixels, like `visit_glyphs`.
pub(crate) fn visit_glyphs_dense(
    stride: usize,
    surface_h: usize,
    x: i32,
    y_top: i32,
    style: VectorTextStyle,
    text: &str,
    max_w: i32,
    density: u32,
    mut emit: impl FnMut(char, i32, i32, &GlyphBitmap, i32),
) -> i32 {
    if density <= 1 {
        return visit_glyphs(stride, surface_h, x, y_top, style, text, max_w, emit);
    }
    if stride == 0 || surface_h == 0 || max_w <= 0 {
        return 0;
    }
    let d = density as i32;
    let (ascent, _) = line_metrics_of(style.face, style.px);
    let baseline = (y_top + ascent) * d;
    let clip_x1 = x.saturating_add(max_w).min(stride as i32);
    let bold = if style.weight == VectorWeight::Semibold {
        d
    } else {
        0
    };
    let dense_px = style.px.saturating_mul(density as u16);
    let mut pen_q6 = 0i32;
    for ch in text.chars() {
        let Some(advance) = with_glyph(style.face, ch, style.px, |g| g.advance_q6) else {
            continue;
        };
        let pen_x = x * d + pen_q6 * d / 64;
        with_glyph(style.face, ch, dense_px, |g| {
            if g.w != 0 && g.h != 0 && !g.coverage.is_empty() {
                for dx in 0..=bold {
                    emit(
                        ch,
                        pen_x + g.left as i32 + dx,
                        baseline + g.top as i32,
                        g,
                        clip_x1 * d,
                    );
                }
            }
        });
        pen_q6 += advance + style.tracking as i32 * 64;
        if x + pen_q6 / 64 >= clip_x1 {
            break;
        }
    }
    (pen_q6 / 64).min(max_w)
}

/// Visit the exact stamped glyphs, including faux semibold and clipped
/// bearings, with the same advances as the CPU rasterizer.
pub(crate) fn visit_glyphs(
    stride: usize,
    surface_h: usize,
    x: i32,
    y_top: i32,
    style: VectorTextStyle,
    text: &str,
    max_w: i32,
    mut emit: impl FnMut(char, i32, i32, &GlyphBitmap, i32),
) -> i32 {
    if stride == 0 || surface_h == 0 || max_w <= 0 {
        return 0;
    }
    let (ascent, _) = line_metrics_of(style.face, style.px);
    let baseline = y_top + ascent;
    let clip_x1 = x.saturating_add(max_w).min(stride as i32);
    let stamps: &[i32] = if style.weight == VectorWeight::Semibold {
        &[0, 1]
    } else {
        &[0]
    };
    let mut pen_q6 = 0i32;
    for ch in text.chars() {
        let pen_x = x + pen_q6 / 64;
        let advance = with_glyph(style.face, ch, style.px, |g| {
            if g.w != 0 && g.h != 0 && !g.coverage.is_empty() {
                for &dx in stamps {
                    let gx0 = pen_x + g.left as i32 + dx;
                    let gy0 = baseline + g.top as i32;
                    emit(ch, gx0, gy0, g, clip_x1);
                }
            }
            g.advance_q6
        });
        let Some(advance) = advance else {
            continue;
        };
        pen_q6 += advance + style.tracking as i32 * 64;
        if x + pen_q6 / 64 >= clip_x1 {
            break;
        }
    }
    (pen_q6 / 64).min(max_w)
}

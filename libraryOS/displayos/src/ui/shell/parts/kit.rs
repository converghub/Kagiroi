//! Drawing that several parts share, on top of `paint` and `widgets`: a
//! part drawn inside its rectangle and nowhere else, words cut to a box,
//! words with a light passing over them, a label that makes way for
//! another, a number whose digits roll, a spinner's rays, a ring, a mark
//! drawn stroke by stroke, and the band that runs along a card at work.
//!
//! Every function draws in the look of its surface (`surface.th`) and in
//! the colors it is given; none reads a clock: times come from the part's
//! `PartLook`. Each also records into a draw list when the surface keeps
//! one (`surface.scene`), as `paint` does.

extern crate alloc;

use super::super::layout::ShellRect;
use super::super::paint::{self, Rgb, Surface};
use super::motion::{self, spin, stroke, swap, ticker};
use crate::ui::text::vector::{self as vtext, VectorFace, VectorTextStyle};

// ---- a part inside its rectangle ---------------------------------------------

/// Runs `f` with `r` as the whole of what it may draw on: whatever it draws
/// outside `r` is cut off. `f` gets the surface to draw on and where `r`
/// lies on it. On a surface of pixels, `f` draws on a copy of `r`'s pixels
/// that is put back after it; on a draw list, inside a clip.
pub(super) fn inside(
    surface: &mut Surface<'_>,
    r: ShellRect,
    f: impl FnOnce(&mut Surface<'_>, ShellRect),
) {
    if surface.scene.is_some() || surface.map.is_some() {
        surface.inside(r, |s| f(s, r));
        return;
    }
    let whole = ShellRect {
        x: 0,
        y: 0,
        w: surface.w as i32,
        h: surface.h as i32,
    };
    let cut = intersect(whole, r);
    if cut.is_empty() {
        return;
    }
    let (w, h) = (cut.w as usize, cut.h as usize);
    let mut pixels = alloc::vec::Vec::new();
    if pixels.try_reserve_exact(w * h).is_err() {
        // Without memory for the copy nothing is drawn: a part never draws
        // where it may not.
        return;
    }
    for y in 0..h {
        let row = (cut.y as usize + y) * surface.w + cut.x as usize;
        pixels.extend_from_slice(&surface.buf[row..row + w]);
    }
    {
        let mut part = Surface {
            buf: &mut pixels,
            w,
            h,
            th: surface.th,
            scene: None,
            dots: None,
            map: None,
            clip: None,
        };
        f(
            &mut part,
            ShellRect {
                x: r.x - cut.x,
                y: r.y - cut.y,
                w: r.w,
                h: r.h,
            },
        );
    }
    for y in 0..h {
        let row = (cut.y as usize + y) * surface.w + cut.x as usize;
        surface.buf[row..row + w].copy_from_slice(&pixels[y * w..(y + 1) * w]);
    }
}

/// Where `a` and `b` overlap; empty when they do not.
pub(super) fn intersect(a: ShellRect, b: ShellRect) -> ShellRect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    if x0 >= x1 || y0 >= y1 {
        ShellRect::EMPTY
    } else {
        ShellRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

/// `r` grown by `by` on every side (shrunk for a negative `by`).
pub(super) const fn grown(r: ShellRect, by: i32) -> ShellRect {
    ShellRect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2,
        h: r.h + by * 2,
    }
}

/// `color` at `strength` over `ground`: how words fade without a surface
/// that knows what is under them.
pub(super) fn faded(ground: Rgb, color: Rgb, strength: f32) -> Rgb {
    paint::mix(ground, color, strength)
}

// ---- words ------------------------------------------------------------------

fn blend(dst: u32, color: Rgb, a: u32) -> u32 {
    let inv = 255 - a;
    let r = (((dst >> 16) & 0xFF) * inv + color[0] as u32 * a + 127) / 255;
    let g = (((dst >> 8) & 0xFF) * inv + color[1] as u32 * a + 127) / 255;
    let b = ((dst & 0xFF) * inv + color[2] as u32 * a + 127) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// The height of a line of `style`: what a label swap or a column of
/// digits shows at once.
pub(super) fn line_h(style: VectorTextStyle) -> i32 {
    let (ascent, descent) = vtext::line_metrics_of(style.face, style.px);
    ascent - descent + 1
}

/// Draws `s` with its line box top at `y` from `x`, cut to `clip` on every
/// side; each pixel takes the color `color_at` gives its column. Returns
/// the advance.
fn text_columns(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    color_at: impl Fn(i32) -> Rgb,
) -> i32 {
    let max_w = (clip.right() - x).max(0);
    if surface.scene.is_some() {
        // One ink for the words, at the same scale as their layout.
        let mut advance = paint::measure(s, style).min(max_w);
        surface.inside(clip, |surface| {
            advance = paint::text(surface, x, y, style, s, max_w);
        });
        return advance;
    }
    // Rasterize at device density. Colors and the returned advance are
    // in layout units, even when only a few device rows are being repainted.
    let map = surface.map;
    let (sw, sh) = surface.pixels();
    let clip = surface.place(clip);
    let (x, y, style) = match map {
        Some(m) => (m.x(x), m.y(y), paint::scaled_style(style, m)),
        None => (x, y, style),
    };
    let max_w = (clip.right() - x).max(0);
    let cut = paint::clipped(surface, clip);
    let buf = &mut *surface.buf;
    let advance = vtext::visit_glyphs(sw, sh, x, y, style, s, max_w, |_, gx0, gy0, g, clip_x1| {
        let Some((x0, y0, x1, y1)) = cut else {
            return;
        };
        let right = clip_x1.min(x1 as i32);
        for row in 0..g.h as i32 {
            let py = gy0 + row;
            if py < y0 as i32 || py >= y1 as i32 {
                continue;
            }
            let src = &g.coverage[row as usize * g.w as usize..][..g.w as usize];
            for (col, &a) in src.iter().enumerate() {
                let px = gx0 + col as i32;
                if a == 0 || px < x0 as i32 || px >= right {
                    continue;
                }
                if let Some(slot) = buf.get_mut(py as usize * sw + px as usize) {
                    let column = map.map_or(px, |m| m.unit_x(px));
                    *slot = blend(*slot, color_at(column), u32::from(a));
                }
            }
        }
    });
    map.map_or(advance, |m| {
        let quarters = m.scale.quarters() as i32;
        (advance * 4 + quarters - 1) / quarters
    })
}

/// Words whose color goes from `from` at their left end to `to` at their
/// right end (a title set in the light's colors), cut to `clip`. `shift`
/// (0.0 to 1.0) moves the colors along the words, round, for a title whose
/// colors flow. On a draw list the words take `from`.
pub(super) fn text_gradient(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    from: Rgb,
    to: Rgb,
    shift: f32,
) -> i32 {
    let width = paint::measure(s, style).max(1) as f32;
    text_columns(
        surface,
        clip,
        x,
        y,
        VectorTextStyle {
            color: from,
            ..style
        },
        s,
        |px| {
            let u = (px - x) as f32 / width + shift;
            let u = u - libm::floorf(u);
            // There and back, so that the colors meet where they wrap.
            let t = if u < 0.5 { u * 2.0 } else { 2.0 - u * 2.0 };
            paint::mix(from, to, t)
        },
    )
}

/// Draws `s` with its line box top at `y` from `x`, cut to `clip` on every
/// side. Returns the advance.
pub(super) fn text_in(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
) -> i32 {
    text_columns(surface, clip, x, y, style, s, |_| style.color)
}

/// The light passing over words that are still working (`motion::sheen`):
/// where the words start and how wide they are (all of them, when they are
/// drawn in pieces), and how far into its passing it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sheen {
    pub x0: i32,
    pub width: i32,
    pub elapsed_ms: u64,
}

impl Sheen {
    /// The light over words `width` wide from `x0`, `elapsed_ms` in.
    pub(super) const fn over_words(x0: i32, width: i32, elapsed_ms: u64) -> Self {
        Self {
            x0,
            width,
            elapsed_ms,
        }
    }

    fn center(&self) -> f32 {
        motion::sheen::center(
            self.width.max(1) as f32,
            self.elapsed_ms,
            super::super::motion::SHEEN_MS,
        )
    }

    /// True while some of the light lies over the words.
    pub(super) fn shows(&self) -> bool {
        motion::sheen::over(self.center(), self.width.max(1) as f32)
    }
}

/// Words that are still working: drawn in their own color with `sheen`'s
/// light toward `bright` over them. Without a sheen they are plain words.
pub(super) fn text_sheen(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    bright: Rgb,
    sheen: Option<Sheen>,
) -> i32 {
    let Some(sheen) = sheen.filter(Sheen::shows) else {
        return text_in(surface, clip, x, y, style, s);
    };
    let (center, width) = (sheen.center(), sheen.width.max(1) as f32);
    text_columns(surface, clip, x, y, style, s, |px| {
        let light = motion::sheen::strength((px - sheen.x0) as f32 + 0.5, center, width);
        paint::mix(style.color, bright, light)
    })
}

/// A label that makes way for another inside `clip`: `old` goes up and
/// fades into `ground`, `new` comes up into its place, `t` (eased) of the
/// way, travelling `travel` pixels. At `t >= 1` this is `new` alone.
pub(super) fn text_swap(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    old: Option<(&str, VectorTextStyle)>,
    new: (&str, VectorTextStyle),
    t: f32,
    travel: f32,
    ground: Rgb,
) {
    let place = swap::swap(t, travel);
    if let Some((words, style)) = old.filter(|_| t < 1.0) {
        let style = VectorTextStyle {
            color: faded(ground, style.color, place.old_strength),
            ..style
        };
        let _ = text_in(
            surface,
            clip,
            x,
            y + libm::roundf(place.old_dy) as i32,
            style,
            words,
        );
    }
    let (words, style) = new;
    let strength = if old.is_some() {
        place.new_strength
    } else {
        1.0
    };
    let dy = if old.is_some() { place.new_dy } else { 0.0 };
    let style = VectorTextStyle {
        color: faded(ground, style.color, strength),
        ..style
    };
    let _ = text_in(surface, clip, x, y + libm::roundf(dy) as i32, style, words);
}

/// Splits `s` into at most `out.len()` lines that each fit `width` in
/// `style`, breaking between any two characters (Japanese has no spaces to
/// break at); a space at the start of a line is left out. Returns how many
/// lines; the last one keeps the rest.
pub(super) fn wrap<'a>(
    s: &'a str,
    style: VectorTextStyle,
    width: i32,
    out: &mut [&'a str],
) -> usize {
    let mut rest = s;
    let mut n = 0;
    while !rest.is_empty() && n < out.len() {
        rest = rest.trim_start_matches(' ');
        if n + 1 == out.len() || paint::measure(rest, style) <= width {
            out[n] = rest;
            return n + 1;
        }
        let mut end = 0;
        for (at, ch) in rest.char_indices() {
            let next = at + ch.len_utf8();
            if paint::measure(&rest[..next], style) > width && end > 0 {
                break;
            }
            end = next;
        }
        // Break after a space when there is one late in the line.
        if let Some(space) = rest[..end].rfind(' ')
            && space > end / 2
        {
            end = space;
        }
        out[n] = &rest[..end];
        rest = &rest[end..];
        n += 1;
    }
    n
}

// ---- numbers ----------------------------------------------------------------

/// The face numbers are set in: every digit as wide as the others, so a
/// column of a ticker stays where it is.
pub(super) fn digits(style: VectorTextStyle) -> VectorTextStyle {
    style.face(VectorFace::FiraMono)
}

/// How wide `cols` columns of a ticker are in `style`.
pub(super) fn ticker_width(style: VectorTextStyle, cols: usize) -> i32 {
    paint::measure("0", digits(style)) * cols as i32
}

/// A number changing from `old` to `new` (`motion::ticker`): `cols`
/// columns ending at `right`, the line box's top at `y`, each column rolling
/// on its strip `elapsed_ms` into the change, for `length_ms` each
/// (`motion::TICKER_MS` for a value that changed, less for a count that
/// steps on fast). With `elapsed_ms` of `None` the number is `new` at rest.
pub(super) fn ticker(
    surface: &mut Surface<'_>,
    right: i32,
    y: i32,
    style: VectorTextStyle,
    old: &str,
    new: &str,
    cols: usize,
    elapsed_ms: Option<u64>,
    length_ms: u64,
) {
    use super::super::motion::{STAGGER_MS, ease_out};
    let style = digits(style);
    let cols = cols.min(ticker::COLUMNS);
    let adv = paint::measure("0", style);
    let lh = line_h(style);
    let (from, to) = (ticker::columns(old, cols), ticker::columns(new, cols));
    let x0 = right - adv * cols as i32;
    let mut buf = [0u8; 4];
    for col in 0..cols {
        let at = match elapsed_ms {
            Some(t) => ticker::column(
                from[col], to[col], col, cols, t, length_ms, STAGGER_MS, ease_out,
            ),
            None => to[col] as f32,
        };
        let clip = ShellRect {
            x: x0 + adv * col as i32,
            y,
            w: adv,
            h: lh,
        };
        let first = libm::floorf(at);
        let frac = at - first;
        let first = first.max(0.0) as usize;
        for (k, dy) in [(first, -frac), (first + 1, 1.0 - frac)] {
            let Some(ch) = ticker::GLYPHS.get(k) else {
                continue;
            };
            if *ch == ' ' || dy >= 1.0 || dy <= -1.0 {
                continue;
            }
            let _ = text_in(
                surface,
                clip,
                clip.x,
                y + libm::roundf(dy * lh as f32) as i32,
                style,
                ch.encode_utf8(&mut buf),
            );
        }
    }
}

/// True while a change of `cols` columns of `length_ms` each is still
/// rolling `elapsed_ms` in.
pub(super) fn ticker_rolling(cols: usize, elapsed_ms: u64, length_ms: u64) -> bool {
    elapsed_ms < ticker::total_ms(cols, length_ms, super::super::motion::STAGGER_MS)
}

// ---- spinners and marks -----------------------------------------------------

/// A working spinner's eight rays round (`cx`, `cy`), `size` across, in
/// `color`: turning `elapsed_ms` in (`None`: one still frame of them), and
/// going away `leaving` (eased, 0.0 to 1.0) of the way when the work ends.
pub(super) fn rays(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgb,
    elapsed_ms: Option<u64>,
    leaving: f32,
) {
    use super::super::motion::{RAYS_FAINT, RAYS_TURN_MS};
    let (scale, turn, strength) = spin::rays_leaving(leaving);
    if strength <= 0.0 {
        return;
    }
    let outer = size * 0.5 * scale;
    let inner = outer * 3.0 / 7.0;
    let thick = (size * 1.5 / 14.0 * scale).max(0.8);
    for i in 0..spin::RAYS {
        let ray = match elapsed_ms {
            Some(t) => spin::ray_strength(i, t, RAYS_TURN_MS, RAYS_FAINT),
            None => spin::ray_strength_at_rest(i, RAYS_FAINT),
        };
        let angle = i as f32 * core::f32::consts::TAU / spin::RAYS as f32 + turn;
        let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
        paint::line(
            surface,
            (cx + sin * inner, cy - cos * inner),
            (cx + sin * outer, cy - cos * outer),
            thick,
            color,
            (255.0 * ray * strength) as u8,
        );
    }
}

/// A ring round (`cx`, `cy`) of `radius` with a bright quarter of `head`
/// over a faint track of `track`, the quarter `elapsed_ms` into its turning
/// (`None`: at the top, still). `fade` is how strong all of it is.
pub(super) fn ring(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    track: (Rgb, u8),
    head: Rgb,
    elapsed_ms: Option<u64>,
    fade: f32,
) {
    if fade <= 0.0 {
        return;
    }
    let alpha = |a: f32| (a * fade).clamp(0.0, 255.0) as u8;
    paint::ring(
        surface,
        cx,
        cy,
        radius,
        thick,
        track.0,
        alpha(f32::from(track.1)),
    );
    let angle = elapsed_ms.map_or(0.0, |t| {
        spin::ring_angle(t, super::super::motion::RING_TURN_MS)
    });
    arc(surface, cx, cy, radius, thick, angle, head, alpha(255.0));
}

/// A quarter of a ring centered on `angle` (clockwise from the top).
fn arc(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    angle: f32,
    color: Rgb,
    alpha: u8,
) {
    let outer = radius + thick / 2.0;
    let inner = radius - thick / 2.0;
    let half = core::f32::consts::FRAC_PI_4;
    // The quarter as a few short strokes keeps it on a draw list too.
    let steps = 8;
    let mut last = None;
    for k in 0..=steps {
        let a = angle - half + 2.0 * half * k as f32 / steps as f32;
        let p = (cx + libm::sinf(a) * radius, cy - libm::cosf(a) * radius);
        if let Some(q) = last {
            paint::line(surface, q, p, outer - inner, color, alpha);
        }
        last = Some(p);
    }
}

/// A part of a ring round (`cx`, `cy`): from `from` (clockwise from the
/// top, in radians) on for `sweep`, `thick` wide, in short strokes. A whole
/// turn and more draws the whole ring; a sweep of nothing draws nothing.
pub(super) fn arc_span(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    from: f32,
    sweep: f32,
    color: Rgb,
    alpha: u8,
) {
    let sweep = sweep.clamp(0.0, core::f32::consts::TAU);
    if sweep <= 0.0 || alpha == 0 {
        return;
    }
    // Eight strokes a quarter, as `ring`'s arc, and at least one.
    let steps = libm::ceilf(sweep / core::f32::consts::FRAC_PI_2 * 8.0).max(1.0) as usize;
    let mut last = None;
    for k in 0..=steps {
        let a = from + sweep * k as f32 / steps as f32;
        let p = (cx + libm::sinf(a) * radius, cy - libm::cosf(a) * radius);
        if let Some(q) = last {
            paint::line(surface, q, p, thick, color, alpha);
        }
        last = Some(p);
    }
}

/// A button that cannot be pressed now: its words in the dimmest ink and a
/// faint outline, whatever touches it. The shell's `widgets::button` has no
/// such look; every part that shows one draws it with this.
pub(super) fn disabled_button(surface: &mut Surface<'_>, r: ShellRect, label: &str) {
    use super::super::widgets::{BUTTON_RADIUS, BUTTON_TEXT_PX};
    let th = surface.th;
    paint::stroke_round_rect(
        surface,
        r,
        BUTTON_RADIUS,
        th.line,
        th.line_alpha.max(40) / 2,
    );
    let style = th.text(BUTTON_TEXT_PX, th.ink_dim);
    let w = paint::measure(label, style);
    let _ = paint::text(
        surface,
        r.x + (r.w - w) / 2,
        th.text_top(r.y + r.h / 2, BUTTON_TEXT_PX),
        style,
        label,
        w + 1,
    );
}

// ---- a spring that comes to rest ---------------------------------------------

/// When `spring`, which moves in units `unit_px` pixels across, comes to
/// rest for good: from the moment it stays closer than `SPRING_SETTLE_PX`
/// to where it goes (`Spring::settles_ms`). What it would still swing
/// about there is less than a pixel, which drawn only flips a pixel or a
/// step of a color there and back (a blink in the recording), so it is
/// drawn where it goes from then on.
pub(super) fn spring_rest_ms(spring: &motion::spring::Spring, unit_px: f32) -> u64 {
    let unit = unit_px.max(f32::MIN_POSITIVE);
    spring.settles_ms(
        super::SPRING,
        super::super::motion::SPRING_SETTLE_PX / unit,
        super::SPRING_REST_LIMIT_MS,
    )
}

/// Where `spring` stands at `now_ms`, and whether it rests: from the
/// moment it comes to rest (`spring_rest_ms`) it stands exactly where it
/// went, as it is drawn with motion off, so a frame drawn there matches one
/// drawn later and its last swings of less than a pixel are not drawn.
pub(super) fn spring_settled(
    spring: &motion::spring::Spring,
    now_ms: u64,
    unit_px: f32,
) -> (f32, bool) {
    if now_ms >= spring_rest_ms(spring, unit_px) {
        (spring.to, true)
    } else {
        (spring.position(super::SPRING, now_ms), false)
    }
}

/// Which mark a part draws when its work ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    /// It went well: a check.
    Check,
    /// It did not: a cross.
    Cross,
}

/// `mark` in the box `size` square with its top left at (`x`, `y`), drawn
/// `fraction` of the way (`motion::stroke`) in `color`.
pub(super) fn mark(
    surface: &mut Surface<'_>,
    x: f32,
    y: f32,
    size: f32,
    which: Mark,
    fraction: f32,
    color: Rgb,
) {
    if fraction <= 0.0 {
        return;
    }
    let unit = size / 16.0;
    let thick = (2.0 * unit).max(1.2);
    let at = |(px, py): (f32, f32)| (x + px * unit, y + py * unit);
    let mut segments = [((0.0, 0.0), (0.0, 0.0)); 4];
    match which {
        Mark::Check => {
            let n = stroke::drawn(&stroke::CHECK, fraction, &mut segments);
            for (a, b) in &segments[..n] {
                paint::line(surface, at(*a), at(*b), thick, color, 255);
            }
        }
        Mark::Cross => {
            let lengths = [
                stroke::length(&stroke::CROSS[0]),
                stroke::length(&stroke::CROSS[1]),
            ];
            let mut each = [0.0f32; 2];
            stroke::turns(&lengths, fraction, &mut each);
            for (path, part) in stroke::CROSS.iter().zip(each) {
                let n = stroke::drawn(path, part, &mut segments);
                for (a, b) in &segments[..n] {
                    paint::line(surface, at(*a), at(*b), thick, color, 255);
                }
            }
        }
    }
}

/// How far a mark that lands is drawn `since_ms` after its work ended:
/// stroke by stroke over `motion::STROKE_MS` along `ease_spring`, after
/// `STROKE_DELAY_MS`.
pub(super) fn mark_drawn(look: &super::PartLook) -> f32 {
    use super::super::motion::{STROKE_DELAY_MS, STROKE_MS};
    look.springy(STROKE_DELAY_MS, STROKE_MS).clamp(0.0, 1.0)
}

/// `ease_out` of a change of `length_ms` that began `since_ms` ago after
/// `delay_ms`: 0.0 before it starts, 1.0 when it is over or long ago
/// (`None`, as with motion off).
pub(super) fn eased(since_ms: Option<u64>, delay_ms: u64, length_ms: u64) -> f32 {
    match since_ms {
        None => 1.0,
        Some(t) => match t.checked_sub(delay_ms) {
            Some(t) => super::super::motion::ease_out(motion::progress(t, length_ms)),
            None => 0.0,
        },
    }
}

/// How far a mark that lands `since_ms` after what it says is drawn: as
/// `mark_drawn` does for a state, for a time of the part's own (`None`:
/// long ago, all of it).
pub(super) fn landed(since_ms: Option<u64>) -> f32 {
    use super::super::motion::{STROKE_DELAY_MS, STROKE_MS, ease_spring};
    match since_ms {
        None => 1.0,
        Some(t) => match t.checked_sub(STROKE_DELAY_MS) {
            Some(t) => ease_spring(motion::progress(t, STROKE_MS)).clamp(0.0, 1.0),
            None => 0.0,
        },
    }
}

/// When a mark that lands is fully drawn.
pub(super) const MARK_MS: u64 =
    super::super::motion::STROKE_DELAY_MS + super::super::motion::STROKE_MS;

// ---- the band of a card at work ---------------------------------------------

/// The band that runs along the top of `card` while it is at work: a short
/// stroke `h` high, from nothing through `a` and `b` back to nothing, its
/// left end `t` (0.0 to 1.0) of the way across from just off the left. Cut
/// to the card.
pub(super) fn band(surface: &mut Surface<'_>, card: ShellRect, h: i32, t: f32, a: Rgb, b: Rgb) {
    let bw = (card.w * 2 / 5).max(1);
    let left = card.x - bw + libm::roundf((card.w + bw) as f32 * t.clamp(0.0, 1.0)) as i32;
    let inner = ShellRect {
        x: card.x + 1,
        y: card.y + 1,
        w: card.w - 2,
        h: h.max(1),
    };
    for x in left.max(inner.x)..(left + bw).min(inner.right()) {
        let u = (x - left) as f32 / bw as f32;
        let (color, strength) = if u < 1.0 / 3.0 {
            (a, u * 3.0)
        } else if u < 2.0 / 3.0 {
            (paint::mix(a, b, (u - 1.0 / 3.0) * 3.0), 1.0)
        } else {
            (b, (1.0 - u) * 3.0)
        };
        for y in inner.y..inner.bottom() {
            paint::blend_px(surface, x, y, color, (strength * 255.0) as u32);
        }
    }
}

#[cfg(test)]
#[test]
fn scale_part_text_and_floating_layers_keep_device_rows_and_outer_clip() {
    use super::super::scale::{DisplayScale, set_shell_scale_for_tests};
    use super::super::theme::ShellThemeV1;
    use super::float;
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            set_shell_scale_for_tests(None);
        }
    }
    let _restore = Restore;
    const BG: u32 = 0xff00_0000;
    for quarters in [4, 5, 6, 7, 8, 12, 16] {
        let scale = DisplayScale::from_quarters(quarters).unwrap();
        set_shell_scale_for_tests(Some(scale));
        let (w, h) = (scale.px(160) as usize + 1, scale.px(90) as usize + 1);
        let mut pixels = alloc::vec![BG; w*h];
        let th = ShellThemeV1::MIDNIGHT;
        let mut surface = Surface::over(&mut pixels, w, h, th).unwrap();
        let label = ShellRect {
            x: 20,
            y: 46,
            w: 115,
            h: 34,
        };
        let zone = surface.place(label);
        let style = th.text(16, [255; 3]);
        // Compare with ordinary text's pen advance. A measured bounding
        // width rounds up and can extend one pixel past the pen.
        let width = paint::text(&mut surface, label.x, label.y, style, "Dawn", label.w);
        let reference = surface.buf.to_vec();
        surface.buf.fill(BG);
        let draw = |s: &mut Surface<'_>| {
            text_columns(s, label, label.x, label.y, style, "Dawn", |column| {
                assert!((label.x - 1..label.right()).contains(&column));
                [255; 3]
            })
        };
        assert_eq!(draw(&mut surface), width);
        let full = surface.buf.to_vec();
        assert!(
            full == reference,
            "part and ordinary text differ at {quarters}"
        );
        assert!(full.iter().any(|&px| px != BG));
        for (i, &px) in full.iter().enumerate() {
            assert!(
                px == BG || zone.contains((i % w) as i32, (i / w) as i32),
                "{quarters} {i}"
            );
        }
        let clip = ShellRect {
            x: 24,
            y: 49,
            w: 19,
            h: 10,
        };
        let cut = surface.place(clip);
        surface.buf.fill(BG);
        float::clipped(&mut surface, clip, |s| {
            assert_eq!(draw(s), width);
        });
        assert!(surface.clip.is_none());
        assert!(surface.buf.iter().any(|&px| px != BG));
        for (i, &px) in surface.buf.iter().enumerate() {
            let inside = cut.contains((i % w) as i32, (i / w) as i32);
            assert_eq!(px, if inside { full[i] } else { BG }, "{quarters} {i}");
        }
        surface.buf.fill(BG);
        float::clipped(&mut surface, clip, |s| {
            float::layer(s, label, 0.5, |s| paint::fill_rect(s, label, [255; 3]));
        });
        for (i, &px) in surface.buf.iter().enumerate() {
            let inside = cut.contains((i % w) as i32, (i / w) as i32);
            assert_eq!(px, if inside { 0xff80_8080 } else { BG }, "{quarters} {i}");
        }
        // A partly scrolled label may begin above and left of the buffer.
        surface.buf.fill(BG);
        let edge = ShellRect {
            x: -5,
            y: -7,
            w: 22,
            h: 15,
        };
        let visible = surface.place(edge);
        text_in(&mut surface, edge, edge.x, edge.y, style, "Dawn");
        assert!(surface.buf.iter().any(|&px| px != BG));
        for (i, &px) in surface.buf.iter().enumerate() {
            assert!(px == BG || visible.contains((i % w) as i32, (i / w) as i32));
        }
    }
}

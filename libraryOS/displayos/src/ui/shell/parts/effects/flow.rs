//! What the effects' grounds share: a field of colors that run across it
//! and move along slowly while it is shown (`field`), where they stand on
//! the motion clock (`phase`), and a four-sided surface filled row by row
//! (`quad`), which is how a card leans on the CPU.
//!
//! A field is a whole picture when it stands still: with motion off it is
//! drawn where its colors start, and it moves only while the clock runs.

use super::super::super::layout::ShellRect;
use super::super::super::motion::FLOW_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::PartLook;

/// How far along its colors a field is at `look`'s clock, 0.0 to 1.0 a
/// round of `FLOW_MS`: 0.0 with the clock stopped.
pub(in super::super) fn phase(look: &PartLook) -> f32 {
    if look.clock_ms == 0 {
        return 0.0;
    }
    (look.clock_ms % FLOW_MS) as f32 / FLOW_MS as f32
}

/// The color `u` of the way round `stops` (a round, wrapping to the first),
/// eased between each two.
fn along(stops: &[Rgb], u: f32) -> Rgb {
    let n = stops.len().max(1);
    let u = (u - libm::floorf(u)) * n as f32;
    let at = (libm::floorf(u) as usize).min(n - 1);
    let t = u - at as f32;
    // Eased, so that a stop is a place the colors linger, not a corner.
    let t = t * t * (3.0 - 2.0 * t);
    paint::mix(stops[at], stops[(at + 1) % n], t)
}

/// A field in `r`, its corners rounded `radius`, of `stops` running from
/// its top left to its bottom right, `phase` of a round along, laid over
/// what is there at `strength` (0.0 to 1.0). The rows sway a little with
/// the phase, so that the colors flow rather than slide. On a draw list
/// it is laid in blocks.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn field(
    surface: &mut Surface<'_>,
    r: ShellRect,
    radius: i32,
    stops: &[Rgb],
    phase: f32,
    strength: f32,
) {
    if r.is_empty() || stops.is_empty() || strength <= 0.0 {
        return;
    }
    // Recorded blocks are in layout units. CPU samples and their clip
    // address physical rows of the framebuffer.
    let (r, radius) = match surface.map {
        Some(m) if surface.scene.is_none() => (m.draw(r), m.len(radius)),
        _ => (r, radius),
    };
    let alpha = (255.0 * strength.min(1.0)) as u32;
    let (w, h) = (r.w.max(1) as f32, r.h.max(1) as f32);
    let tau = core::f32::consts::TAU;
    let u_at = |x: i32, y: i32| {
        let (fx, fy) = ((x - r.x) as f32 / w, (y - r.y) as f32 / h);
        let sway = 0.06 * libm::sinf(tau * (fy * 0.8 + phase));
        fx * 0.62 + fy * 0.38 + sway + phase
    };
    let rad = radius.max(0) as f32;
    // How much of the pixel area from (`x`, `y`) `w` x `h` lies inside the
    // rounded corners, by its middle.
    let cover_at = |x: i32, y: i32, w: i32, h: i32| {
        let (dx, dy) = (
            corner_off(x + w / 2, r.x, r.right(), rad),
            corner_off(y + h / 2, r.y, r.bottom(), rad),
        );
        if dx > 0.0 && dy > 0.0 {
            (rad + 0.5 - libm::sqrtf(dx * dx + dy * dy)).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    if surface.scene.is_some() {
        // A draw list takes blocks: 6 pixels inside, and 2 in the rounded
        // corners, so that they stay round.
        let in_corner = |x: i32, y: i32, w: i32, h: i32| {
            (x < r.x + radius || x + w > r.right() - radius)
                && (y < r.y + radius || y + h > r.bottom() - radius)
        };
        let block = |surface: &mut Surface<'_>, x: i32, y: i32, w: i32, h: i32| {
            let cover = cover_at(x, y, w, h);
            if cover > 0.0 {
                let color = along(stops, u_at(x + w / 2, y + h / 2));
                paint::blend_rect(
                    surface,
                    ShellRect { x, y, w, h },
                    color,
                    (alpha as f32 * cover) as u8,
                );
            }
        };
        let step = 6;
        let mut y = r.y;
        while y < r.bottom() {
            let bh = step.min(r.bottom() - y);
            let mut x = r.x;
            while x < r.right() {
                let bw = step.min(r.right() - x);
                if in_corner(x, y, bw, bh) {
                    let mut sy = y;
                    while sy < y + bh {
                        let mut sx = x;
                        while sx < x + bw {
                            let (sw, sh) = (2.min(x + bw - sx), 2.min(y + bh - sy));
                            block(surface, sx, sy, sw, sh);
                            sx += sw;
                        }
                        sy += 2.min(y + bh - sy);
                    }
                } else {
                    block(surface, x, y, bw, bh);
                }
                x += bw;
            }
            y += bh;
        }
        return;
    }
    let Some((x0, y0, x1, y1)) = paint::clipped(surface, r) else {
        return;
    };
    let (stride, _) = surface.pixels();
    for y in y0 as i32..y1 as i32 {
        let row = y as usize * stride;
        for x in x0 as i32..x1 as i32 {
            // Inside the rounded corners, softly at their edge.
            let (dx, dy) = (
                corner_off(x, r.x, r.right(), rad),
                corner_off(y, r.y, r.bottom(), rad),
            );
            let cover = if dx > 0.0 && dy > 0.0 {
                (rad + 0.5 - libm::sqrtf(dx * dx + dy * dy)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if cover <= 0.0 {
                continue;
            }
            let a = (alpha as f32 * cover) as u32;
            let color = along(stops, u_at(x, y));
            if let Some(px) = surface.buf.get_mut(row + x as usize) {
                *px = over(*px, color, a);
            }
        }
    }
}

/// How far pixel `v` lies into a rounded corner of the span `lo..hi`, from
/// the corner circle's center; 0 outside the corners.
fn corner_off(v: i32, lo: i32, hi: i32, rad: f32) -> f32 {
    let c = v as f32 + 0.5;
    let near = lo as f32 + rad;
    let far = hi as f32 - rad;
    if c < near {
        near - c
    } else if c > far {
        c - far
    } else {
        0.0
    }
}

fn over(dst: u32, color: Rgb, a: u32) -> u32 {
    let a = a.min(255);
    let inv = 255 - a;
    let ch = |s: u32, c: u8| (((dst >> s) & 0xFF) * inv + u32::from(c) * a + 127) / 255;
    0xFF00_0000 | (ch(16, color[0]) << 16) | (ch(8, color[1]) << 8) | ch(0, color[2])
}

/// A four-sided surface with its corners at `corners` (top left, top right,
/// bottom right, bottom left), filled with `color` row by row and its edges
/// drawn soft. Every row it crosses is one span: the four sides lean, they
/// do not cross.
pub(in super::super) fn quad(
    surface: &mut Surface<'_>,
    corners: [(f32, f32); 4],
    color: Rgb,
    alpha: u8,
) {
    let top = corners.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    let bottom = corners.iter().map(|c| c.1).fold(f32::MIN, f32::max);
    let edges = [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[3]),
        (corners[3], corners[0]),
    ];
    let mut y = libm::floorf(top) as i32;
    while (y as f32) < bottom {
        let cy = y as f32 + 0.5;
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for ((x0, y0), (x1, y1)) in edges {
            let (a, b) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
            if cy < a || cy > b || (b - a) < f32::EPSILON {
                continue;
            }
            let x = x0 + (x1 - x0) * (cy - y0) / (y1 - y0);
            lo = lo.min(x);
            hi = hi.max(x);
        }
        if hi > lo {
            let x0 = libm::roundf(lo) as i32;
            let x1 = libm::roundf(hi) as i32;
            paint::blend_rect(
                surface,
                ShellRect {
                    x: x0,
                    y,
                    w: x1 - x0,
                    h: 1,
                },
                color,
                alpha,
            );
        }
        y += 1;
    }
    for (a, b) in edges {
        paint::line(surface, a, b, 1.0, color, alpha / 2);
    }
}

/// The ground of a view drawn as a field in `r`: the card under it and
/// `stops` over it, softer on a light look, flowing (`phase`) while
/// `flowing` and the clock runs, and `lift` (0.0 to 1.0) brighter.
pub(in super::super) fn ground(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    stops: &[Rgb],
    flowing: bool,
    lift: f32,
) {
    let th = surface.th;
    let radius = super::super::scaled(&th, 10);
    paint::fill_round_rect(surface, r, radius, th.card, 255);
    let strength = if th.dark() { 0.42 } else { 0.30 };
    let at = if flowing { phase(look) } else { 0.0 };
    field(
        surface,
        r,
        radius,
        stops,
        at,
        strength + 0.18 * lift.clamp(0.0, 1.0),
    );
    paint::stroke_round_rect(surface, r, radius, th.line, th.line_alpha.max(24));
}

#[cfg(test)]
#[test]
fn scale_color_field_samples_the_physical_clip() {
    use super::super::super::scale::{DisplayScale, Pixels};
    use super::super::super::theme::ShellThemeV1;
    let mut buf = [0u32; 120 * 80];
    let mut s = Surface::over(&mut buf, 120, 80, ShellThemeV1::MIDNIGHT).unwrap();
    s.map = Some(Pixels::of(
        DisplayScale::from_quarters(16).unwrap(),
        120,
        80,
    ));
    (s.w, s.h) = (30, 20);
    let cut = ShellRect {
        x: 57,
        y: 45,
        w: 17,
        h: 9,
    };
    s.clip = Some(cut);
    let r = ShellRect {
        x: 12,
        y: 10,
        w: 10,
        h: 7,
    };
    field(&mut s, r, 0, &[[255; 3]], 0.0, 1.0);
    for (i, &px) in s.buf.iter().enumerate() {
        assert_eq!(
            px == 0xffff_ffff,
            cut.contains((i % 120) as i32, (i / 120) as i32)
        );
    }
}

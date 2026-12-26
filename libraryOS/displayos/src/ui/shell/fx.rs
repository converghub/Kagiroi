//! How a window arrives and how it leaves.
//!
//! A window gathers from grains: 2px squares that leave the place it was
//! asked for (its tab in the top bar, the terminal's input line, or the
//! middle of the screen's lower edge) and fly to the cells of its
//! rectangle. A grain bound for a cell near the start sets out first; the
//! farthest waits up to `DELAY` of the time. Every grain is drawn on the
//! 4px grid. Grains in flight and those that land on the rim are in the
//! warm color, those inside settle in the faint ink. When all have landed
//! the window's own surface comes over them in `SHELL_FX_SETTLE_MS`. A
//! window that leaves does the reverse: its surface goes, and its grains
//! fly back to where it was asked for.
//!
//! With motion off there are no grains: the surface fades in or out in
//! `SHELL_FX_PLAIN_MS`. The shell draws this on its own surface, under
//! where the window is, and the window itself is shown when the effect
//! has run its time. A frame is a pure function of the effect and the
//! clock.

use super::dots;
use super::grain_paint::GrainTiming;
use super::layout::{ShellLayoutV1, ShellRect};
use super::paint::{self, Surface};

/// How long the grains of an arriving window fly.
pub const SHELL_FX_ENTER_MS: u64 = super::motion::WINDOW_ENTER_MS;
/// How long the grains of a leaving window fly back.
pub const SHELL_FX_LEAVE_MS: u64 = super::motion::WINDOW_LEAVE_MS;
/// How long the window's surface takes to come over its landed grains,
/// and to go before they leave.
pub const SHELL_FX_SETTLE_MS: u64 = super::motion::FADE_MS;
/// How long a window fades in or out with motion off.
pub const SHELL_FX_PLAIN_MS: u64 = super::motion::FADE_MS;
/// Most grains one window is made of: a large window takes coarser cells
/// so that a frame costs about the same whatever its size.
pub const SHELL_FX_MAX_GRAINS: usize = 2048;

/// The grid every grain is drawn on.
const GRID: i32 = 4;
/// Side of a grain.
const GRAIN: i32 = 2;
/// The finest cell a window is divided into: one grain each.
const CELL: i32 = 8;
/// Share of the time the farthest grain waits before it sets out.
const DELAY: f32 = 0.45;
/// Share of the time one grain flies.
const FLIGHT: f32 = 0.55;
/// How far apart the grains set out, around where the window was asked for.
const SPREAD: (i32, i32) = (40, 10);

/// The length of an effect: `grains` with motion on.
pub const fn shell_fx_duration_ms(enter: bool, grains: bool) -> u64 {
    match (grains, enter) {
        (false, _) => SHELL_FX_PLAIN_MS,
        (true, true) => SHELL_FX_ENTER_MS + SHELL_FX_SETTLE_MS,
        (true, false) => SHELL_FX_LEAVE_MS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFxKindV1 {
    /// The window gathers from `origin`.
    Enter,
    /// The window comes apart and its grains go back to `origin`.
    Leave,
}

/// What the window that arrives or leaves looks like, so that the surface
/// the grains become is the one the window then shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellFxLookV1 {
    pub title_h: u8,
    pub title_bg: [u8; 3],
    pub title_ink: [u8; 3],
    pub border: [u8; 3],
    /// The window's own ground; `None` for one that shows what lies under it.
    pub body: Option<[u8; 3]>,
    /// The buttons at the right end of the title band, drawn with their
    /// marks (`ShellWindowMarkV1`) in `title_ink` at this strength; `None`
    /// for a window without them.
    pub buttons: Option<u8>,
}

/// Size of a title band button and the space around it, as the window
/// manager places them.
const BUTTON: i32 = 10;
const BUTTON_GAP: i32 = 2;
const BUTTON_PAD: i32 = 8;

/// One window on its way in or out. Rectangles and points are relative to
/// the shell's surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellFxV1 {
    pub kind: ShellFxKindV1,
    pub window: u16,
    pub rect: ShellRect,
    /// Where the window was asked for: the grains start and end here.
    pub origin: (i32, i32),
    pub title: &'static str,
    pub look: ShellFxLookV1,
    pub started_ms: u64,
    /// False with motion off: no grains, only a short fade.
    pub grains: bool,
}

impl ShellFxV1 {
    pub const fn duration_ms(&self) -> u64 {
        shell_fx_duration_ms(matches!(self.kind, ShellFxKindV1::Enter), self.grains)
    }

    /// True when the effect has run its time at `now_ms`.
    pub const fn done(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) >= self.duration_ms()
    }
}

/// Where a window was asked for, for its grains to start from and go back
/// to: below its tab in the top bar while the bar shows one, else at the
/// terminal's `caret` (surface pixels) when there is one, else the middle
/// of the screen just above the status bar.
pub fn shell_fx_origin(
    layout: &ShellLayoutV1,
    snap: Option<&super::snapshot::ShellSnapshotV1>,
    window: u16,
    caret: Option<(i32, i32)>,
) -> (i32, i32) {
    if let Some(tab) = snap.and_then(|snap| super::views::tab_place(layout, snap, Some(window))) {
        let r = tab.0;
        return (r.x + r.w / 2, r.bottom());
    }
    if let Some(caret) = caret {
        return caret;
    }
    (layout.w / 2, layout.status.y.min(layout.h) - CELL)
}

/// `v` on the grid.
fn on_grid(v: f32) -> i32 {
    libm::roundf(v / GRID as f32) as i32 * GRID
}

/// Where a grain lands along one axis of a window from `start` to `end`:
/// `offset` in, on the grid, and inside the window. The last cell of a row
/// or a column may reach past the window, and its middle with it; a grain
/// that landed there would lie outside the window's rim, where the window
/// that comes over the grains does not cover it and nothing takes it away
/// when the effect is over.
fn landing(start: i32, offset: i32, end: i32) -> i32 {
    let mut at = on_grid((start + offset) as f32);
    while at + GRAIN > end && at - GRID >= start {
        at -= GRID;
    }
    at
}

/// The side of the cells `r` is divided into: `CELL`, or coarser in steps
/// of the grid until no more than `SHELL_FX_MAX_GRAINS` fit.
fn cell_of(r: ShellRect) -> i32 {
    let mut cell = CELL;
    while ((r.w / cell + 1) as usize) * ((r.h / cell + 1) as usize) > SHELL_FX_MAX_GRAINS {
        cell += GRID;
    }
    cell
}

/// One grain of `fx`: where it sets out, where it lands, when it sets out
/// (share of the flight time) and whether it lands on the rim.
#[derive(Clone, Copy)]
struct Grain {
    from: (f32, f32),
    to: (f32, f32),
    delay: f32,
    rim: bool,
}

/// The grains of `fx`, one per cell, in rows.
fn grains(fx: &ShellFxV1) -> impl Iterator<Item = Grain> {
    let r = fx.rect;
    let cell = cell_of(r);
    let (ox, oy) = (fx.origin.0 as f32, fx.origin.1 as f32);
    let far = [
        (r.x, r.y),
        (r.right(), r.y),
        (r.x, r.bottom()),
        (r.right(), r.bottom()),
    ]
    .into_iter()
    .map(|(x, y)| libm::hypotf(x as f32 - ox, y as f32 - oy))
    .fold(1.0f32, f32::max);
    let cols = ((r.w + cell - 1) / cell).max(0);
    let rows = ((r.h + cell - 1) / cell).max(0);
    (0..rows).flat_map(move |row| {
        (0..cols).map(move |col| {
            let (x, y) = (col * cell, row * cell);
            let to = (
                landing(r.x, x + cell / 2 - GRAIN / 2, r.right()) as f32,
                landing(r.y, y + cell / 2 - GRAIN / 2, r.bottom()) as f32,
            );
            let (h1, h2) = (
                dots::hash(r.x + x, r.y + y),
                dots::hash(r.y + y + 3, r.x + x),
            );
            let from = (
                ox - SPREAD.0 as f32 / 2.0 + h1 * SPREAD.0 as f32,
                oy - SPREAD.1 as f32 / 2.0 + h2 * SPREAD.1 as f32,
            );
            Grain {
                from,
                to,
                delay: libm::hypotf(to.0 - ox, to.1 - oy) / far * DELAY,
                rim: col == 0 || row == 0 || col == cols - 1 || row == rows - 1,
            }
        })
    })
}

/// How many grains `fx` is made of.
pub fn shell_fx_grain_count(fx: &ShellFxV1) -> usize {
    grains(fx).count()
}

/// The part of the surface a frame of `fx` can touch, inside `layout`.
pub fn shell_fx_cover(layout: &ShellLayoutV1, fx: &ShellFxV1) -> ShellRect {
    let r = fx.rect;
    let (mut x0, mut y0, mut x1, mut y1) = (r.x, r.y, r.right(), r.bottom());
    if fx.grains {
        let (ox, oy) = fx.origin;
        let reach = GRID + GRAIN;
        x0 = x0.min(ox - SPREAD.0 / 2 - reach);
        y0 = y0.min(oy - SPREAD.1 / 2 - reach);
        x1 = x1.max(ox + SPREAD.0 / 2 + reach);
        y1 = y1.max(oy + SPREAD.1 / 2 + reach);
    }
    let (x0, y0) = (x0.max(0), y0.max(0));
    let (x1, y1) = (x1.min(layout.w), y1.min(layout.h));
    if x0 >= x1 || y0 >= y1 {
        return ShellRect::EMPTY;
    }
    ShellRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// The surface a window shows: body, title band, outline and, at `title`
/// strength, its title. Only the upper `rows` of its height are drawn, and
/// they end in a straight edge.
fn window(surface: &mut Surface<'_>, fx: &ShellFxV1, rows: i32, strength: f32, title: f32) {
    let r = fx.rect;
    let rows = rows.clamp(0, r.h);
    if rows == 0 || strength <= 0.01 {
        return;
    }
    // Everything below the shown rows is cut off: a recording surface is
    // told so, a painted one is drawn into its upper part only.
    let limit = (r.y + rows).clamp(0, surface.h as i32) as usize;
    let w = surface.w;
    let th = surface.th;
    if let Some(scene) = surface.scene.as_deref_mut() {
        let before = scene.set_clip(Some(ShellRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: limit as i32,
        }));
        window_parts(surface, fx, strength, title);
        if let Some(scene) = surface.scene.as_deref_mut() {
            scene.set_clip(before);
        }
        return;
    }
    let Some(pixels) = surface.buf.get_mut(..limit * w) else {
        return;
    };
    let mut top = Surface {
        buf: pixels,
        w,
        h: limit,
        th,
        dots: None,
        scene: None,
        map: None,
        clip: None,
    };
    window_parts(&mut top, fx, strength, title);
}

/// The parts `window` draws, on a surface already cut to the shown rows.
fn window_parts(top: &mut Surface<'_>, fx: &ShellFxV1, strength: f32, title: f32) {
    let r = fx.rect;
    let th = top.th;
    let radius = th.radius();
    let a8 = (dots::clamp01(strength) * 255.0) as u8;
    let look = fx.look;
    let band_h = i32::from(look.title_h).min(r.h - 2).max(0);
    if let Some(body) = look.body {
        paint::fill_round_rect(top, r, radius, body, a8);
    }
    let band = ShellRect {
        x: r.x + 1,
        y: r.y + 1,
        w: r.w - 2,
        h: band_h,
    };
    if band.h > 0 && band.w > 0 {
        // Rounded like the window above, straight where the client begins.
        paint::fill_round_rect(
            top,
            ShellRect {
                h: band.h + radius,
                ..band
            },
            (radius - 1).max(0),
            look.title_bg,
            a8,
        );
        if let Some(body) = look.body {
            paint::fill_rect(
                top,
                ShellRect {
                    x: band.x,
                    y: band.bottom(),
                    w: band.w,
                    h: radius.min(r.bottom() - 1 - band.bottom()).max(0),
                },
                paint::mix(look.title_bg, body, strength),
            );
        }
        if title > 0.01 {
            let style = th.text(
                13,
                paint::mix(look.title_bg, look.title_ink, title * strength),
            );
            let text_w = paint::measure(fx.title, style).min((band.w - 96).max(0));
            let _ = paint::text(
                top,
                band.x + (band.w - text_w) / 2,
                th.text_top(band.y + band_h / 2, 13),
                style,
                fx.title,
                text_w + 1,
            );
            // The buttons come with the title.
            if let Some(ink) = look.buttons {
                let cy = r.y + ((band_h - BUTTON) / 2).max(1) + BUTTON / 2;
                let marks = super::views::ShellWindowMarkV1::ALL;
                for (at, mark) in marks.into_iter().rev().enumerate() {
                    let cx =
                        r.right() - BUTTON_PAD - BUTTON / 2 - at as i32 * (BUTTON + BUTTON_GAP);
                    super::views::window_mark(
                        top,
                        mark,
                        (cx as f32, cy as f32),
                        look.title_ink,
                        (dots::clamp01(title * strength) * f32::from(ink)) as u8,
                    );
                }
            }
        }
    }
    paint::stroke_round_rect(top, r, radius, look.border, a8);
}

/// A window as it stands when nothing moves: body, title band, outline,
/// title and buttons, as the effect leaves it. For a display that has no
/// window manager to draw the frame of what it shows in the work area.
pub(super) fn draw_window(surface: &mut Surface<'_>, fx: &ShellFxV1) {
    window(surface, fx, fx.rect.h, 1.0, 1.0);
}

/// One frame of `fx` at `now_ms` on `surface`, which paints or records it.

/// One frame of `fx` at `now_ms` on `surface`, which paints or records it.
/// Nothing once the effect has run its time.
pub(super) fn draw(surface: &mut Surface<'_>, fx: &ShellFxV1, now_ms: u64) {
    let _ = frame(surface, fx, now_ms, || 0);
}

/// `cubic-bezier`-free ease of a grain's flight: fast away, gently in.
fn flight(l: f32) -> f32 {
    let u = 1.0 - l;
    1.0 - u * u * u
}

/// The grains of `fx` with the flight `p` along (0: all at the start, 1:
/// all landed).
fn draw_grains(surface: &mut Surface<'_>, fx: &ShellFxV1, p: f32) -> u64 {
    let th = surface.th;
    let (warm, faint) = (th.warm(), th.ink_faint);
    let mut drawn = 0u64;
    for g in grains(fx) {
        let l = dots::clamp01((p - g.delay) / FLIGHT);
        if l <= 0.0 {
            continue;
        }
        let e = flight(l);
        let x = on_grid(g.from.0 + (g.to.0 - g.from.0) * e);
        let y = on_grid(g.from.1 + (g.to.1 - g.from.1) * e);
        let (color, alpha) = if l < 1.0 {
            (warm, 0.35 + 0.65 * l)
        } else if g.rim {
            (warm, 1.0)
        } else {
            (faint, 0.5)
        };
        paint::blend_rect(
            surface,
            ShellRect {
                x,
                y,
                w: GRAIN,
                h: GRAIN,
            },
            color,
            (alpha * 255.0) as u8,
        );
        drawn += 1;
    }
    drawn
}

fn frame(
    surface: &mut Surface<'_>,
    fx: &ShellFxV1,
    now_ms: u64,
    clock: impl Fn() -> u64,
) -> GrainTiming {
    if fx.done(now_ms) || fx.rect.is_empty() {
        return GrainTiming::default();
    }
    let start = clock();
    let t = now_ms.saturating_sub(fx.started_ms);
    let enter = matches!(fx.kind, ShellFxKindV1::Enter);
    let share = |from: u64, len: u64| t.saturating_sub(from) as f32 / len.max(1) as f32;
    let mut spots = 0;
    if !fx.grains {
        let s = dots::clamp01(share(0, SHELL_FX_PLAIN_MS));
        let strength = if enter { s } else { 1.0 - s };
        window(surface, fx, fx.rect.h, strength, strength);
    } else if enter {
        spots = draw_grains(surface, fx, dots::clamp01(share(0, SHELL_FX_ENTER_MS)));
        if t >= SHELL_FX_ENTER_MS {
            let s = dots::clamp01(share(SHELL_FX_ENTER_MS, SHELL_FX_SETTLE_MS));
            window(surface, fx, fx.rect.h, s, s);
        }
    } else {
        let gone = dots::clamp01(share(0, SHELL_FX_SETTLE_MS));
        spots = draw_grains(
            surface,
            fx,
            1.0 - dots::clamp01(share(0, SHELL_FX_LEAVE_MS)),
        );
        window(surface, fx, fx.rect.h, 1.0 - gone, 1.0 - gone);
    }
    GrainTiming {
        compute_ticks: 0,
        paint_ticks: clock().saturating_sub(start),
        spots,
    }
}

/// Draws one frame of `fx` at `now_ms` over a finished surface. Nothing is
/// drawn once the effect has run its time.
pub fn render_shell_fx(buf: &mut [u32], layout: &ShellLayoutV1, fx: &ShellFxV1, now_ms: u64) {
    render_shell_fx_timed(buf, layout, fx, now_ms, || 0);
}

/// `render_shell_fx`, measured on `clock`.
pub fn render_shell_fx_timed(
    buf: &mut [u32],
    layout: &ShellLayoutV1,
    fx: &ShellFxV1,
    now_ms: u64,
    clock: impl Fn() -> u64,
) -> GrainTiming {
    let Some(mut surface) = super::surface_of(buf, layout) else {
        return GrainTiming::default();
    };
    frame(&mut surface, fx, now_ms, clock)
}

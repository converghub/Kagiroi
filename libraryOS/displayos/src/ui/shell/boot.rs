//! The boot scene: what Dawn shows from its first frame until the system is
//! ready, and how that turns into the desktop.
//!
//! The scene is the boot's timetable. Every step the display can time is a
//! row: a sign, its name, a bar of dots on a shared time axis and the time
//! it was reached. A running step's bar grows with the clock behind a
//! bright head; a step the boot went on without shows a dash. Nothing here
//! is decoration: a bar is as long as its step took.
//!
//! When the system is ready the table does not give way to the desktop, it
//! becomes it (`render_shell_boot_assembly`): the bars brighten once, come
//! apart into grains, and each grain flies a curve to the place of a dot in
//! a panel, while a light runs round each frame as it is built.
//!
//! A frame is a pure function of the clock and the step times.

use super::dots::{self, ShellDotV1, Step};
use super::format;
use super::layout::{ShellLayoutV1, ShellRect};
use super::paint::{self, Rgb, Surface};
use super::snapshot::{SHELL_STARTUP_STEPS, ShellStartupV1};
use super::theme::ShellThemeV1;
use crate::ui::text::vector::VectorTextStyle;

/// How long the table takes to become the desktop.
pub const SHELL_BOOT_ASSEMBLE_MS: u64 = 1_600;

/// The time axis is at least this long, so that a fast boot does not
/// stretch its first steps across the screen.
const SPAN_MIN_MS: u64 = 3_000;
/// Distance between the dots of the ground.
const FIELD_PITCH: i32 = 16;

/// One frame of the scene: the clock and the steps timed so far, both in
/// milliseconds since power on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellBootFrameV1 {
    pub now_ms: u64,
    pub startup: ShellStartupV1,
}

/// Where the parts of a timetable stand.
#[derive(Clone, Copy)]
pub(super) struct Table {
    /// Center of the signs.
    pub(super) sign_x: i32,
    pub(super) label_x: i32,
    pub(super) label_w: i32,
    /// The time axis: where zero and the end of the span stand.
    pub(super) track: (i32, i32),
    /// Right end of the times.
    pub(super) time_right: i32,
    pub(super) y: i32,
    pub(super) row_h: i32,
    pub(super) px: u16,
}

/// Length of the time axis: the boot so far, in whole half seconds, with
/// room for the running step.
pub(super) fn span_ms(startup: &ShellStartupV1, now_ms: u64) -> u64 {
    let reached = startup.at_ms.iter().copied().max().unwrap_or(0);
    let end = match startup.ready_ms() {
        Some(ready) => ready.max(reached),
        None => reached.max(now_ms).saturating_add(250),
    };
    (end.div_ceil(500) * 500).max(SPAN_MIN_MS)
}

/// The state of every row at `now_ms` on an axis of `span` milliseconds. A
/// step runs from the step reached last before it. The first step not yet
/// reached is running; one that later steps have passed was left out.
pub(super) fn steps(
    startup: &ShellStartupV1,
    now_ms: u64,
    span: u64,
) -> [Step; SHELL_STARTUP_STEPS] {
    let at = |i: usize| Some(startup.at_ms[i]).filter(|at| *at != 0 && *at <= now_ms);
    let share = |ms: u64| ms as f32 / span.max(1) as f32;
    let newest = (0..SHELL_STARTUP_STEPS).filter_map(at).max().unwrap_or(0);
    let over = startup.ready_ms().is_some_and(|ready| now_ms >= ready);
    let mut running_given = false;
    core::array::from_fn(|i| match at(i) {
        Some(reached) => {
            let from = (0..SHELL_STARTUP_STEPS)
                .filter(|j| *j != i)
                .filter_map(at)
                .filter(|other| *other <= reached)
                .max()
                .unwrap_or(0);
            Step::Done {
                from: share(from),
                to: share(reached),
            }
        }
        None if over || (i + 1..SHELL_STARTUP_STEPS).any(|j| at(j).is_some()) => Step::Skip,
        None if !running_given => {
            running_given = true;
            Step::Run {
                from: share(newest),
                now: share(now_ms),
            }
        }
        None => Step::Wait,
    })
}

fn faded(bg: Rgb, color: Rgb, alpha: f32) -> Rgb {
    paint::mix(bg, color, alpha)
}

/// One row of a timetable with its top at `y`. `time` is what stands at the
/// right end; `alpha` fades the whole row into `bg`.
pub(super) fn row(
    surface: &mut Surface<'_>,
    table: &Table,
    y: i32,
    (label, step, time): (&str, Step, Option<&str>),
    ms: u64,
    (pulse, alpha): (f32, f32),
    bg: Rgb,
) {
    if alpha <= 0.01 {
        return;
    }
    let th = surface.th;
    let cy = y + table.row_h / 2;
    dots::step_sign(surface, (table.sign_x as f32, cy as f32), step, ms, alpha);
    let ink = match step {
        Step::Wait | Step::Skip => th.ink_dim,
        Step::Run { .. } => th.ink,
        Step::Done { .. } => th.ink_soft,
    };
    let _ = paint::text(
        surface,
        table.label_x,
        th.text_top(cy, table.px),
        th.text(table.px, faded(bg, ink, alpha)),
        label,
        table.label_w,
    );
    // The track: a faint dot at every quarter of the span.
    for quarter in 0..=4 {
        let x = table.track.0 + (table.track.1 - table.track.0) * quarter / 4;
        dots::dot(surface, x as f32 + 0.5, cy as f32, 0.8, th.ink, 0.1 * alpha);
    }
    dots::step_bar(surface, table.track, cy as f32, step, pulse, alpha);
    if let Some(time) = time {
        let color = match step {
            Step::Run { .. } => th.warm(),
            _ => th.ink_faint,
        };
        let _ = paint::text_right(
            surface,
            table.time_right,
            th.text_top(cy, table.px),
            th.text(table.px, faded(bg, color, alpha)),
            time,
            70,
        );
    }
}

/// What stands at the right end of a row: when the step was reached, how
/// long the running one has taken, or nothing.
pub(super) fn row_time(
    startup: &ShellStartupV1,
    i: usize,
    step: Step,
    now_ms: u64,
) -> Option<format::ShellText> {
    match step {
        Step::Done { .. } => Some(format::seconds(startup.at_ms[i])),
        Step::Run { .. } => Some(format::seconds(now_ms)),
        Step::Skip | Step::Wait => None,
    }
}

struct Geometry {
    w: i32,
    h: i32,
    x0: i32,
    caption_y: i32,
    clock_y: i32,
    clock_pitch: f32,
    table: Table,
}

fn geometry(w: usize, h: usize) -> Geometry {
    let (w, h) = (
        w.min(i32::MAX as usize) as i32,
        h.min(i32::MAX as usize) as i32,
    );
    let x0 = w * 10 / 100;
    let row_h = (h * 54 / 100 / SHELL_STARTUP_STEPS as i32).clamp(18, 28);
    let label_w = (w * 12 / 100).clamp(80, 150);
    let clock_pitch = (w as f32 / 280.0).clamp(3.0, 5.0);
    let caption_y = h * 21 / 100;
    let clock_y = caption_y + 16;
    Geometry {
        w,
        h,
        x0,
        caption_y,
        clock_y,
        clock_pitch,
        table: Table {
            sign_x: x0 + 6,
            label_x: x0 + 24,
            label_w,
            track: (x0 + 24 + label_w + 16, w * 82 / 100),
            time_right: w * 82 / 100 + 76,
            y: clock_y + dots::digits_height(clock_pitch) + h * 6 / 100,
            row_h,
            px: 13,
        },
    }
}

/// The band a frame repaints: the clock and the table, in the pixels of a
/// `w` x `h` surface.
pub fn shell_boot_band(w: usize, h: usize) -> ShellRect {
    let map = super::scale::Pixels::of(super::scale::shell_scale(), w, h);
    map.place(band_in_units(
        map.units.0.max(0) as usize,
        map.units.1.max(0) as usize,
    ))
}

/// `shell_boot_band` on a surface measured in the shell's own units.
fn band_in_units(w: usize, h: usize) -> ShellRect {
    let g = geometry(w, h);
    let top = (g.caption_y - 12).max(0);
    let bottom = (g.table.y + g.table.row_h * SHELL_STARTUP_STEPS as i32 + 20).min(g.h);
    ShellRect {
        x: 0,
        y: top,
        w: g.w,
        h: bottom - top,
    }
}

/// The scene has colors of its own: it plays before a saved composition,
/// and so a saved look, can be read.
pub(super) const THEME: ShellThemeV1 = ShellThemeV1::MIDNIGHT;

/// The dots of the ground inside `r`. They stand still; `wave` (0 to 1)
/// sends one ring through them from the middle of the surface.
fn field(surface: &mut Surface<'_>, r: ShellRect, wave: f32) {
    let th = surface.th;
    let cool = th.cool();
    let (w, h) = (surface.w as f32, surface.h as f32);
    // The ring spreads at an even pace, slowing a little at the end.
    let ring = (1.0 - (1.0 - wave) * (1.0 - wave)) * w * 0.75;
    let first_row = (r.y.max(0) - FIELD_PITCH / 2)
        .div_euclid(FIELD_PITCH)
        .max(0);
    let mut row = first_row;
    loop {
        let y = row * FIELD_PITCH + FIELD_PITCH / 2;
        if y >= r.bottom() || y >= surface.h as i32 {
            break;
        }
        row += 1;
        if y < r.y {
            continue;
        }
        let mut x = FIELD_PITCH / 2;
        while x < surface.w as i32 {
            let (mut alpha, mut radius) = (0.055f32, 0.9f32);
            if wave > 0.0 && wave < 1.0 {
                let (dx, dy) = (x as f32 - w * 0.46, y as f32 - h * 0.5);
                let off = libm::fabsf(libm::sqrtf(dx * dx + dy * dy) - ring);
                if off < 34.0 {
                    let k = (1.0 - off / 34.0) * (1.0 - wave);
                    alpha += k * 0.5;
                    radius += k;
                }
            }
            dots::dot(surface, x as f32, y as f32, radius, cool, alpha);
            x += FIELD_PITCH;
        }
    }
}

/// The clock and the table. `pulse` and `alpha` as in `row`.
fn table(
    surface: &mut Surface<'_>,
    g: &Geometry,
    frame: &ShellBootFrameV1,
    pulse: f32,
    alpha: f32,
) {
    if alpha <= 0.01 {
        return;
    }
    let th = surface.th;
    let bg = th.ground;
    let now = frame.now_ms;
    let _ = paint::text(
        surface,
        g.x0,
        g.caption_y - 8,
        VectorTextStyle::new(11, faded(bg, th.ink_faint, alpha))
            .semibold()
            .tracking(2),
        "起動",
        80,
    );
    // The clock stops at the moment the system was ready.
    let shown = frame
        .startup
        .ready_ms()
        .filter(|ready| now >= *ready)
        .unwrap_or(now);
    let clock = format::text(format_args!("{}.{:02}", shown / 1000, (shown % 1000) / 10));
    dots::digits(
        surface,
        (g.x0, g.clock_y),
        g.clock_pitch,
        (clock.as_str(), clock.as_str().chars().count().max(4)),
        None,
        th.warm(),
        alpha,
    );
    let span = span_ms(&frame.startup, now);
    let states = steps(&frame.startup, now, span);
    for (i, step) in states.iter().enumerate() {
        // Rows come in one after another at the start of the scene.
        let enter = dots::out_expo(dots::seg(now as f32, 0.0, 450.0 + i as f32 * 45.0));
        let time = row_time(&frame.startup, i, *step, now);
        row(
            surface,
            &g.table,
            g.table.y + i as i32 * g.table.row_h,
            (
                ShellStartupV1::LABELS[i],
                *step,
                time.as_ref().map(|t| t.as_str()),
            ),
            now,
            (pulse, alpha * enter.max(0.35)),
            bg,
        );
    }
}

/// Paints one frame. `full` also paints the ground outside the band, which
/// never changes afterwards.
pub fn render_shell_boot_frame(
    buf: &mut [u32],
    w: usize,
    h: usize,
    frame: &ShellBootFrameV1,
    full: bool,
) {
    let Some(mut surface) = Surface::over(buf, w, h, THEME) else {
        return;
    };
    draw_frame(&mut surface, frame, full);
}

/// One frame of the table on `surface`, which paints or records it.
pub(super) fn draw_frame(surface: &mut Surface<'_>, frame: &ShellBootFrameV1, full: bool) {
    let (w, h) = (surface.w, surface.h);
    let g = geometry(w, h);
    let band = band_in_units(w, h);
    let ground = if full {
        ShellRect {
            x: 0,
            y: 0,
            w: g.w,
            h: g.h,
        }
    } else {
        band
    };
    paint::fill_rect(surface, ground, THEME.ground);
    field(surface, ground, 0.0);
    table(surface, &g, frame, 0.0, 1.0);
}

/// `src` over `dst` at `alpha` (0 to 256), a row span at a time.
fn blend_span(dst: &mut [u32], src: &[u32], alpha: u32) {
    if alpha >= 256 {
        dst.copy_from_slice(src);
        return;
    }
    if alpha == 0 {
        return;
    }
    let inv = 256 - alpha;
    for (d, s) in dst.iter_mut().zip(src) {
        let rb = ((*s & 0x00FF_00FF) * alpha + (*d & 0x00FF_00FF) * inv) >> 8;
        let g = ((*s & 0x0000_FF00) * alpha + (*d & 0x0000_FF00) * inv) >> 8;
        *d = 0xFF00_0000 | (rb & 0x00FF_00FF) | (g & 0x0000_FF00);
    }
}

/// The outline of `r` as far as `k` (0 to 1) of the way round, clockwise
/// from its top left, with the light that draws it at its end.
fn outline(surface: &mut Surface<'_>, r: ShellRect, k: f32) {
    if k <= 0.0 || k >= 1.0 || r.w < 4 || r.h < 4 {
        return;
    }
    let th = surface.th;
    let total = 2.0 * (r.w + r.h) as f32;
    let mut left = total * k;
    let sides = [
        (r.x, r.y, r.w, true, 1),
        (r.right() - 1, r.y, r.h, false, 1),
        (r.right() - 1, r.bottom() - 1, r.w, true, -1),
        (r.x, r.bottom() - 1, r.h, false, -1),
    ];
    let mut tip = (r.x as f32, r.y as f32);
    for (x, y, len, across, dir) in sides {
        if left <= 0.0 {
            break;
        }
        let run = (left.min(len as f32)) as i32;
        let rect = match (across, dir) {
            (true, 1) => ShellRect { x, y, w: run, h: 1 },
            (true, _) => ShellRect {
                x: x - run + 1,
                y,
                w: run,
                h: 1,
            },
            (false, 1) => ShellRect { x, y, w: 1, h: run },
            (false, _) => ShellRect {
                x,
                y: y - run + 1,
                w: 1,
                h: run,
            },
        };
        paint::blend_rect(surface, rect, th.line, 46);
        tip = match (across, dir) {
            (true, d) => ((x + d * run) as f32, y as f32),
            (false, d) => (x as f32, (y + d * run) as f32),
        };
        left -= len as f32;
    }
    let clip = dots::everywhere(surface);
    dots::glow(
        surface,
        clip,
        tip.0,
        tip.1,
        8.0,
        th.hot(),
        0.7 * (1.0 - k * 0.6),
    );
    dots::dot(surface, tip.0, tip.1, 1.2, th.hot(), 1.0 - k * 0.6);
}

/// One frame of the table becoming the desktop, `elapsed_ms` after the
/// system was ready. `desktop` is the finished desktop frame drawn without
/// the dots that carry its quantities, and `dots` are those dots: each one
/// leaves a bar of the table as a grain and lands in its place. `frame` is
/// the last frame of the scene. At `SHELL_BOOT_ASSEMBLE_MS` the result is
/// `desktop` with every dot in place.
pub fn render_shell_boot_assembly(
    buf: &mut [u32],
    layout: &ShellLayoutV1,
    frame: &ShellBootFrameV1,
    elapsed_ms: u64,
    desktop: &[u32],
    grains: &[ShellDotV1],
) {
    render_shell_boot_assembly_timed(buf, layout, frame, elapsed_ms, desktop, grains, || 0);
}

pub fn render_shell_boot_assembly_timed(
    buf: &mut [u32],
    layout: &ShellLayoutV1,
    frame: &ShellBootFrameV1,
    elapsed_ms: u64,
    desktop: &[u32],
    grains: &[ShellDotV1],
    clock: impl Fn() -> u64,
) -> super::GrainTiming {
    let (w, h) = (layout.w.max(0) as usize, layout.h.max(0) as usize);
    let Some(len) = w.checked_mul(h).filter(|len| *len != 0) else {
        return super::GrainTiming::default();
    };
    // The table becomes the desktop pixel by pixel, which the shell does at
    // scale one only: on a display with a scale the desktop is shown at once.
    if buf.len() < len || desktop.len() < len || layout.units.is_some() {
        return super::GrainTiming::default();
    }
    let t = elapsed_ms.min(SHELL_BOOT_ASSEMBLE_MS) as f32 / 1000.0;
    let g = geometry(w, h);
    let mut surface = Surface {
        buf: &mut buf[..len],
        w,
        h,
        th: THEME,
        dots: None,
        scene: None,
        map: None,
        clip: None,
    };
    let whole = dots::everywhere(&surface);
    let chrome = dots::in_out(dots::seg(t, 0.20, 0.80));
    let card_alpha = |at: usize| {
        dots::out_expo(dots::seg(
            t,
            0.36 + at as f32 * 0.09,
            0.96 + at as f32 * 0.09,
        ))
    };
    // The ground of the scene, then the desktop over it as far as it has come.
    let cards = layout.panels.iter().flatten().count();
    if chrome < 1.0 || (0..cards).any(|at| card_alpha(at) < 1.0) {
        paint::fill_rect(&mut surface, whole, THEME.ground);
        field(&mut surface, whole, dots::seg(t, 0.10, 1.30));
    }
    let chrome8 = (chrome * 256.0) as u32;
    for y in 0..h {
        let row = y * w;
        let card = layout
            .panels
            .iter()
            .flatten()
            .enumerate()
            .find(|(_, p)| (y as i32) >= p.rect.y && (y as i32) < p.rect.bottom());
        match card {
            Some((at, placement)) => {
                let x0 = placement.rect.x.clamp(0, w as i32) as usize;
                let x1 = placement.rect.right().clamp(0, w as i32) as usize;
                let own = (card_alpha(at) * 256.0) as u32;
                blend_span(
                    &mut surface.buf[row..row + x0],
                    &desktop[row..row + x0],
                    chrome8,
                );
                blend_span(
                    &mut surface.buf[row + x0..row + x1],
                    &desktop[row + x0..row + x1],
                    own,
                );
                blend_span(
                    &mut surface.buf[row + x1..row + w],
                    &desktop[row + x1..row + w],
                    chrome8,
                );
            }
            None => blend_span(
                &mut surface.buf[row..row + w],
                &desktop[row..row + w],
                chrome8,
            ),
        }
    }
    // A light runs round each frame as it is built.
    surface.th = layout.theme;
    // The home has no frame.
    if layout.desk.is_none() {
        outline(
            &mut surface,
            layout.main,
            dots::out_expo(dots::seg(t, 0.20, 1.10)),
        );
    }
    for (at, placement) in layout.panels.iter().flatten().enumerate() {
        outline(
            &mut surface,
            placement.rect,
            dots::out_expo(dots::seg(
                t,
                0.36 + at as f32 * 0.09,
                1.16 + at as f32 * 0.09,
            )),
        );
    }
    // The table brightens once and goes.
    surface.th = THEME;
    let pulse = dots::seg(t, 0.0, 0.12) * (1.0 - dots::seg(t, 0.12, 0.34));
    table(
        &mut surface,
        &g,
        frame,
        pulse,
        1.0 - dots::seg(t, 0.22, 0.62),
    );

    // Every dot of the desktop leaves a bar of the table and flies to its
    // place.
    let span = span_ms(&frame.startup, frame.now_ms);
    let states = steps(&frame.startup, frame.now_ms, span);
    let mut bars = [(0.0f32, 0.0f32, 0.0f32); SHELL_STARTUP_STEPS];
    let mut bar_count = 0usize;
    for (i, step) in states.iter().enumerate() {
        if let Step::Done { from, to } = *step {
            let track = (g.table.track.1 - g.table.track.0) as f32;
            bars[bar_count] = (
                g.table.track.0 as f32 + track * from,
                g.table.track.0 as f32 + track * to,
                (g.table.y + i as i32 * g.table.row_h + g.table.row_h / 2) as f32,
            );
            bar_count += 1;
        }
    }
    if bar_count == 0 {
        bars[0] = (
            g.table.track.0 as f32,
            g.table.track.1 as f32,
            (g.table.y + g.table.row_h * 3) as f32,
        );
        bar_count = 1;
    }
    let (hot, warm) = (THEME.hot(), THEME.warm());
    let mut batch = super::grain_paint::GrainBatch::new(&mut surface, clock);
    for (n, grain) in grains.iter().enumerate() {
        let n = n as i32;
        let to = grain.center();
        let radius = grain.radius();
        let alpha = grain.strength();
        let delay = dots::hash(n, 7) * 0.46;
        let (start, end) = (0.24 + delay, 0.86 + delay);
        let k = dots::out_expo(dots::seg(t, start, end));
        if t >= end {
            // Landed: in place, bright for a moment.
            let since = t - end;
            let flash = 1.0 - dots::seg(since, 0.0, 0.26);
            if flash <= 0.0 {
                batch.dot(to.0, to.1, radius, grain.color, alpha);
                continue;
            }
            batch.dot(
                to.0,
                to.1,
                radius + 0.4 * flash,
                paint::mix(grain.color, hot, flash * 0.8),
                alpha.max(flash * 0.9),
            );
            if flash > 0.4 && dots::hash(n, 3) < 0.12 {
                batch.glow(to.0, to.1, 9.0, warm, (flash - 0.4) * 0.7);
            }
            continue;
        }
        if k <= 0.0 {
            continue;
        }
        let bar = bars[(n as usize) % bar_count];
        let from = (dots::lerp(bar.0, bar.1, dots::hash(n, 3)), bar.2);
        let bend = ((dots::hash(n, 11) - 0.5) * 200.0, -70.0);
        for tail in (0..3).rev() {
            let e = dots::clamp01(k - tail as f32 * 0.035);
            let (x, y) = dots::flight(from, to, bend, e);
            batch.dot(
                x,
                y,
                1.5 - tail as f32 * 0.35,
                if tail == 0 { hot } else { warm },
                (if tail == 0 { 0.95 } else { 0.3 }) * (0.4 + 0.6 * k),
            );
        }
    }
    batch.finish()
}

/// Rasterize the seven fixed text rows once. The ground and its advancing
/// wave are shaded independently by the GPU throughout the assembly.
pub fn boot_table_image(
    buf: &mut [u32],
    w: usize,
    h: usize,
    frame: &ShellBootFrameV1,
) -> Option<super::alloc::sync::Arc<super::alloc::vec::Vec<u32>>> {
    // A texture of the GPU renderer, which draws at scale one only.
    if !super::scale::shell_scale().is_one() {
        return None;
    }
    let band = shell_boot_band(w, h);
    let start = (band.y as usize).checked_mul(w)?;
    let len = (band.h as usize).checked_mul(w)?;
    let mut tex = super::alloc::vec::Vec::new();
    tex.try_reserve_exact(len).ok()?;
    let mut surface = Surface {
        buf: buf.get_mut(..w.checked_mul(h)?)?,
        w,
        h,
        th: THEME,
        dots: None,
        scene: None,
        map: None,
        clip: None,
    };
    paint::fill_rect(&mut surface, band, THEME.ground);
    table(&mut surface, &geometry(w, h), frame, 0., 1.);
    tex.extend_from_slice(surface.buf.get(start..start + len)?);
    Some(super::alloc::sync::Arc::new(tex))
}
pub fn boot_material(layout: &ShellLayoutV1, t: f32) -> [f32; 48] {
    let mut u = [0.; 48];
    u[10] = dots::seg(t, 0.10, 1.30);
    u[11] = 1. - dots::seg(t, 0.22, 0.62);
    u[12..15].copy_from_slice(&THEME.ground.map(|n| n as f32 / 255.));
    u[15] = dots::in_out(dots::seg(t, 0.20, 0.80));
    u[16..19].copy_from_slice(&THEME.cool().map(|n| n as f32 / 255.));
    u[19] = t;
    for (part, r) in u[20..44]
        .chunks_exact_mut(4)
        .zip(core::iter::once(layout.main).chain(layout.panels.iter().flatten().map(|p| p.rect)))
    {
        part.copy_from_slice(&[r.x, r.y, r.w, r.h].map(|v| v as f32));
    }
    u
}
/// The boot window owns this immutable trajectory data for one assembly.
pub fn boot_grain_scene(
    layout: &ShellLayoutV1,
    frame: &ShellBootFrameV1,
    dots: &[ShellDotV1],
) -> Option<super::alloc::sync::Arc<super::GrainScene>> {
    use super::grain_scene::{Grain, GrainMotion, GrainScene};
    let g = geometry(layout.w.max(0) as usize, layout.h.max(0) as usize);
    let span = span_ms(&frame.startup, frame.now_ms);
    let states = steps(&frame.startup, frame.now_ms, span);
    let mut bars = [(0.0f32, 0.0f32, 0.0f32); SHELL_STARTUP_STEPS];
    let mut bar_count = 0usize;
    for (i, step) in states.iter().enumerate() {
        if let Step::Done { from, to } = *step {
            let track = (g.table.track.1 - g.table.track.0) as f32;
            bars[bar_count] = (
                g.table.track.0 as f32 + track * from,
                g.table.track.0 as f32 + track * to,
                (g.table.y + i as i32 * g.table.row_h + g.table.row_h / 2) as f32,
            );
            bar_count += 1;
        }
    }
    if bar_count == 0 {
        bars[0] = (
            g.table.track.0 as f32,
            g.table.track.1 as f32,
            (g.table.y + g.table.row_h * 3) as f32,
        );
        bar_count = 1;
    }
    let mut grains = super::alloc::vec::Vec::new();
    grains.try_reserve_exact(dots.len()).ok()?;
    for (i, grain) in dots.iter().enumerate() {
        let n = i as i32;
        let bar = bars[i % bar_count];
        let seed = dots::hash(n, 3);
        let to = grain.center();
        let rgb = grain.color.map(|c| c as f32 / 255.);
        grains.push(Grain {
            path: [dots::lerp(bar.0, bar.1, seed), bar.2, to.0, to.1],
            curve: [
                (dots::hash(n, 11) - 0.5) * 200.,
                -70.,
                0.24 + dots::hash(n, 7) * 0.46,
                0.,
            ],
            style: [seed, 0., 0., grain.radius()],
            color: [rgb[0], rgb[1], rgb[2], grain.strength()],
        });
    }
    GrainScene::from_records(
        GrainMotion::Boot,
        grains,
        [THEME.hot(), THEME.warm(), THEME.cool()],
    )
}

/// Draws `s` centered on (`cx`, `cy`).
#[allow(dead_code)]
fn centered(surface: &mut Surface<'_>, cx: i32, cy: i32, style: VectorTextStyle, s: &str) {
    let w = paint::measure(s, style);
    let _ = paint::text(
        surface,
        cx - w / 2,
        paint::text_top(cy, style.px),
        style,
        s,
        w + 2,
    );
}

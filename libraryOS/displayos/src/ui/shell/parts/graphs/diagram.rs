//! Drawing the graphs group's parts share: who works on Kagiroi (with a
//! shape of its own, so that no one is told apart by color alone), a node
//! with its name cut with an ellipsis when it does not fit, a line drawn
//! part of the way (plain or dashed) with an arrow head, rows that come one
//! after another, a part's title and the line under it that says what is
//! chosen, and the choosing of a node by pointer or keyboard in a sample to
//! try.
//!
//! To be moved into `kit.rs` once another group needs it. Nothing here
//! reads a clock: times come from the part's `PartLook`.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS, ease_out,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::base::spinner::{self, Spin};
use super::super::motion::stagger;
use super::super::{PartLook, REST, ShellPartStateV1, ShellPartsTryV1, kit, scaled};
use crate::ui::text::vector::VectorTextStyle;

// ---- who works on Kagiroi ---------------------------------------------------------

/// Who does a piece of the work on Kagiroi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Actor {
    /// The person at the screen.
    Me,
    /// Claude Code in the guest.
    Guest,
    /// Claude on the host (the Mac), reached through MCP.
    Host,
    /// The live-swap supervisor in the guest (`swapd`).
    Swapd,
    /// The package service in the guest (`pkgd`).
    Pkgd,
    /// The host's session that hands out the work (the lead).
    Lead,
    /// One of the host's agents, each in its own lane.
    Lane,
    /// Kagiroi itself: the kernel and what keeps the record.
    Kagiroi,
}

impl Actor {
    /// The name in full.
    pub(in super::super) const fn name(self) -> &'static str {
        match self {
            Self::Me => "本人",
            Self::Guest => "ゲストの Claude",
            Self::Host => "ホスト側の Claude",
            Self::Swapd => "入れ替えの監督",
            Self::Pkgd => "パッケージのサービス",
            Self::Lead => "まとめ役",
            Self::Lane => "ホスト側の担当",
            Self::Kagiroi => "Kagiroi",
        }
    }

    /// The name where room is short.
    pub(in super::super) const fn short(self) -> &'static str {
        match self {
            Self::Me => "本人",
            Self::Guest => "ゲスト",
            Self::Host => "ホスト",
            Self::Swapd => "swapd",
            Self::Pkgd => "pkgd",
            Self::Lead => "まとめ役",
            Self::Lane => "担当",
            Self::Kagiroi => "Kagiroi",
        }
    }

    /// The shape of its mark: told apart without its color.
    pub(in super::super) const fn shape(self) -> Shape {
        match self {
            Self::Me => Shape::Circle,
            Self::Guest => Shape::Square,
            Self::Host => Shape::Diamond,
            Self::Swapd => Shape::Triangle,
            Self::Pkgd => Shape::Ring,
            Self::Lead => Shape::Bar,
            Self::Lane => Shape::Hollow,
            Self::Kagiroi => Shape::Dot,
        }
    }

    /// The color of its mark. Words stay in the inks.
    pub(in super::super) const fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Me => th.ink_soft,
            Self::Guest => th.brand,
            Self::Host => th.brand_low,
            Self::Swapd => th.ok,
            Self::Pkgd => th.ink_faint,
            Self::Lead => th.ink,
            Self::Lane => th.ink_soft,
            Self::Kagiroi => th.ink_dim,
        }
    }
}

/// The shape of a mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Shape {
    Circle,
    Square,
    Diamond,
    Triangle,
    Ring,
    Bar,
    Hollow,
    Dot,
}

/// A mark of `shape` `size` across round (`cx`, `cy`) in `color`,
/// `strength` of the way in.
pub(in super::super) fn glyph(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    shape: Shape,
    color: Rgb,
    strength: f32,
) {
    if strength <= 0.0 {
        return;
    }
    let half = size / 2.0;
    let alpha = (255.0 * strength.clamp(0.0, 1.0)) as u8;
    match shape {
        Shape::Circle => paint::fill_circle(surface, cx, cy, half, color, alpha),
        Shape::Dot => paint::fill_circle(surface, cx, cy, half * 0.6, color, alpha),
        Shape::Ring => paint::ring(surface, cx, cy, half - 1.0, 1.6, color, alpha),
        Shape::Hollow => {
            let r = ShellRect {
                x: libm::roundf(cx - half) as i32,
                y: libm::roundf(cy - half) as i32,
                w: libm::roundf(size) as i32,
                h: libm::roundf(size) as i32,
            };
            paint::stroke_round_rect(surface, r, 2, color, alpha);
            paint::stroke_round_rect(surface, kit::grown(r, -1), 1, color, alpha / 2);
        }
        Shape::Square | Shape::Bar | Shape::Diamond | Shape::Triangle => {
            // Each pixel as far as the shape covers it, sampled four times.
            let x0 = libm::floorf(cx - half - 1.0) as i32;
            let x1 = libm::ceilf(cx + half + 1.0) as i32;
            let y0 = libm::floorf(cy - half - 1.0) as i32;
            let y1 = libm::ceilf(cy + half + 1.0) as i32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let mut cover = 0u32;
                    for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                        let (dx, dy) = (x as f32 + sx - cx, y as f32 + sy - cy);
                        let inside = match shape {
                            Shape::Square => {
                                libm::fabsf(dx) <= half * 0.82 && libm::fabsf(dy) <= half * 0.82
                            }
                            Shape::Bar => libm::fabsf(dx) <= half && libm::fabsf(dy) <= half * 0.42,
                            Shape::Diamond => libm::fabsf(dx) + libm::fabsf(dy) <= half * 1.05,
                            _ => {
                                // Pointing up.
                                let t = (dy + half) / size;
                                dy <= half * 0.8 && dy >= -half && libm::fabsf(dx) <= t * half
                            }
                        };
                        cover += u32::from(inside);
                    }
                    if cover > 0 {
                        paint::blend_px(surface, x, y, color, u32::from(alpha) * cover / 4);
                    }
                }
            }
        }
    }
}

// ---- words --------------------------------------------------------------------

/// Draws `s` from `x` with its line box top at `y` in at most `room`: cut
/// with an ellipsis where it no longer fits. Returns how wide it was drawn.
pub(in super::super) fn fit(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) -> i32 {
    if room <= 0 || s.is_empty() {
        return 0;
    }
    if paint::measure(s, style) <= room {
        return paint::text(surface, x, y, style, s, room + 1);
    }
    #[cfg(test)]
    paint::note_short(s);
    let dots = paint::measure("…", style);
    let mut end = 0;
    for (at, ch) in s.char_indices() {
        let next = at + ch.len_utf8();
        if paint::measure(&s[..next], style) + dots > room {
            break;
        }
        end = next;
    }
    let head = s[..end].trim_end();
    let w = if head.is_empty() {
        0
    } else {
        paint::text(surface, x, y, style, head, room)
    };
    let _ = paint::text(surface, x + w, y, style, "…", (room - w).max(0) + 1);
    w + dots
}

/// How wide `s` is drawn by `fit` in at most `room`.
pub(in super::super) fn fit_width(s: &str, style: VectorTextStyle, room: i32) -> i32 {
    paint::measure(s, style).min(room.max(0))
}

/// `s` centered on `cx`, in at most `room`.
pub(in super::super) fn fit_center(
    surface: &mut Surface<'_>,
    cx: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) {
    let w = fit_width(s, style, room);
    let _ = fit(surface, cx - w / 2, y, style, s, room);
}

/// `s` ending at `right`, in at most `room`.
pub(in super::super) fn fit_right(
    surface: &mut Surface<'_>,
    right: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) {
    let w = fit_width(s, style, room);
    let _ = fit(surface, right - w, y, style, s, room);
}

/// The small words of a graph: names on nodes, notes.
pub(in super::super) fn note(th: &ShellThemeV1, color: Rgb) -> VectorTextStyle {
    th.text(11, color)
}

/// Values and what a row says.
pub(in super::super) fn value(th: &ShellThemeV1, color: Rgb) -> VectorTextStyle {
    th.text(12, color)
}

// ---- a part's frame ----------------------------------------------------------------

/// Where a graph part lays out: its title line, the drawing and the line
/// under it.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Frame {
    pub head: ShellRect,
    pub body: ShellRect,
    pub foot: ShellRect,
}

/// The room round a part's drawing.
pub(in super::super) fn pad(th: &ShellThemeV1) -> i32 {
    scaled(th, 8)
}

/// `r` split into a title line, the drawing and one line under it.
pub(in super::super) fn frame(th: &ShellThemeV1, r: ShellRect) -> Frame {
    let pad = pad(th);
    let head_h = scaled(th, 18);
    let foot_h = scaled(th, 16);
    let inner = kit::grown(r, -pad);
    let head = ShellRect { h: head_h, ..inner };
    let foot = ShellRect {
        y: inner.bottom() - foot_h,
        h: foot_h,
        ..inner
    };
    let body = ShellRect {
        x: inner.x,
        y: head.bottom() + scaled(th, 4),
        w: inner.w,
        h: (foot.y - scaled(th, 4) - head.bottom() - scaled(th, 4)).max(0),
    };
    Frame { head, body, foot }
}

/// The part's title at the left of `head`, and `aside` at its right in
/// the faint ink, as room allows.
pub(in super::super) fn head(surface: &mut Surface<'_>, head: ShellRect, title: &str, aside: &str) {
    let th = surface.th;
    let cy = head.y + head.h / 2;
    let title_style = th.text(13, th.ink).semibold();
    let tw = fit(
        surface,
        head.x,
        th.text_top(cy, 13),
        title_style,
        title,
        head.w * 3 / 5,
    );
    let room = head.w - tw - scaled(&th, 12);
    if room > scaled(&th, 24) {
        fit_right(
            surface,
            head.right(),
            th.text_top(cy, 11),
            note(&th, th.ink_faint),
            aside,
            room,
        );
    }
}

/// The line under the drawing: `new`, coming up in place of `old` `t`
/// (eased) of the way, in `style`.
pub(in super::super) fn foot(
    surface: &mut Surface<'_>,
    foot: ShellRect,
    old: Option<&str>,
    new: &str,
    style: VectorTextStyle,
    t: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let cy = foot.y + foot.h / 2;
    let y = th.text_top(cy, 11);
    let clip = ShellRect {
        y: foot.y - scaled(&th, 2),
        h: foot.h + scaled(&th, 4),
        ..foot
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    match old.filter(|o| *o != new && t < 1.0) {
        Some(old) => {
            let place = super::super::motion::swap::swap(t, travel);
            let gone = VectorTextStyle {
                color: kit::faded(ground, style.color, place.old_strength),
                ..style
            };
            // Inside, the clip may stand elsewhere on the surface it gets
            // (a copy of its pixels): the words move with it.
            kit::inside(surface, clip, |surface, inner| {
                let _ = fit(
                    surface,
                    inner.x,
                    y - clip.y + inner.y + libm::roundf(place.old_dy) as i32,
                    gone,
                    old,
                    inner.w,
                );
            });
            let coming = VectorTextStyle {
                color: kit::faded(ground, style.color, place.new_strength),
                ..style
            };
            // Inside, the clip may stand elsewhere on the surface it gets
            // (a copy of its pixels): the words move with it.
            kit::inside(surface, clip, |surface, inner| {
                let _ = fit(
                    surface,
                    inner.x,
                    y - clip.y + inner.y + libm::roundf(place.new_dy) as i32,
                    coming,
                    new,
                    inner.w,
                );
            });
        }
        None => {
            let _ = fit(surface, foot.x, y, style, new, foot.w);
        }
    }
}

// ---- nodes ----------------------------------------------------------------------

/// How a node is drawn.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Node<'a> {
    pub label: &'a str,
    /// The mark before the label: whose node it is.
    pub mark: Option<(Shape, Rgb)>,
    pub ink: Rgb,
    pub edge: Rgb,
    pub edge_alpha: u8,
    /// The wash over its ground (0: none), in `edge`'s color.
    pub wash: u8,
    /// A dashed outline: what has not happened yet, or is only planned.
    pub dashed: bool,
    /// A heavier outline: the one chosen or at work.
    pub strong: bool,
    /// How strong all of it is: nodes come in and fade.
    pub strength: f32,
}

impl<'a> Node<'a> {
    /// A plain node named `label` in the look `th`.
    pub(in super::super) fn plain(th: &ShellThemeV1, label: &'a str) -> Self {
        Self {
            label,
            mark: None,
            ink: th.ink_soft,
            edge: th.line,
            edge_alpha: line_alpha(th),
            wash: 0,
            dashed: false,
            strong: false,
            strength: 1.0,
        }
    }

    /// The node of `actor`, named `label`.
    pub(in super::super) fn of(th: &ShellThemeV1, actor: Actor, label: &'a str) -> Self {
        Self {
            mark: Some((actor.shape(), actor.color(th))),
            ..Self::plain(th, label)
        }
    }
}

/// How strong the hairlines of a look are drawn: some looks keep their
/// lines very faint, which a graph's lines cannot be.
pub(in super::super) fn line_alpha(th: &ShellThemeV1) -> u8 {
    th.line_alpha.max(56)
}

/// `node` in `r`, its ground `ground` (what is behind it, so that its own
/// card shows over lines), the label centered when there is no mark.
pub(in super::super) fn node(surface: &mut Surface<'_>, r: ShellRect, n: &Node<'_>, ground: Rgb) {
    let th = surface.th;
    if n.strength <= 0.0 || r.w <= 2 || r.h <= 2 {
        return;
    }
    let s = n.strength.clamp(0.0, 1.0);
    let radius = (r.h / 3).min(scaled(&th, 6));
    let card = kit::faded(ground, th.card, s);
    paint::fill_round_rect(surface, r, radius, card, 255);
    if n.wash > 0 {
        paint::fill_round_rect(surface, r, radius, n.edge, (f32::from(n.wash) * s) as u8);
    }
    let alpha = (f32::from(n.edge_alpha) * s) as u8;
    if n.dashed {
        dashed_rect(surface, r, n.edge, alpha);
    } else {
        paint::stroke_round_rect(surface, r, radius, n.edge, alpha);
        if n.strong {
            paint::stroke_round_rect(surface, kit::grown(r, -1), radius - 1, n.edge, alpha / 2);
        }
    }
    let pad = scaled(&th, 6);
    let style = note(&th, kit::faded(ground, n.ink, s));
    let y = th.text_top(r.y + r.h / 2, 11);
    match n.mark {
        Some((shape, color)) => {
            let size = scaled(&th, 8) as f32;
            glyph(
                surface,
                (r.x + pad) as f32 + size / 2.0,
                (r.y + r.h / 2) as f32,
                size,
                shape,
                color,
                s,
            );
            let x = r.x + pad + size as i32 + scaled(&th, 4);
            let _ = fit(surface, x, y, style, n.label, r.right() - pad / 2 - x);
        }
        None => fit_center(surface, r.x + r.w / 2, y, style, n.label, r.w - 4),
    }
}

/// A dashed outline of `r` with square corners.
pub(in super::super) fn dashed_rect(
    surface: &mut Surface<'_>,
    r: ShellRect,
    color: Rgb,
    alpha: u8,
) {
    let (x0, y0) = (r.x as f32 + 0.5, r.y as f32 + 0.5);
    let (x1, y1) = ((r.right() - 1) as f32 + 0.5, (r.bottom() - 1) as f32 + 0.5);
    let dash = Dash::of(&surface.th);
    for (a, b) in [
        ((x0, y0), (x1, y0)),
        ((x1, y0), (x1, y1)),
        ((x1, y1), (x0, y1)),
        ((x0, y1), (x0, y0)),
    ] {
        dashed(surface, a, b, 1.0, color, alpha, dash, 1.0);
    }
}

// ---- lines ----------------------------------------------------------------------

/// The dashes of a dashed line: how long a dash and a gap are.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Dash {
    pub on: f32,
    pub off: f32,
}

impl Dash {
    pub(in super::super) fn of(th: &ShellThemeV1) -> Self {
        Self {
            on: scaled(th, 4) as f32,
            off: scaled(th, 3) as f32,
        }
    }
}

/// A line from `a` to `b` in dashes, drawn `drawn` (0.0 to 1.0) of its
/// length from `a`.
pub(in super::super) fn dashed(
    surface: &mut Surface<'_>,
    a: (f32, f32),
    b: (f32, f32),
    thick: f32,
    color: Rgb,
    alpha: u8,
    dash: Dash,
    drawn: f32,
) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = libm::sqrtf(dx * dx + dy * dy);
    if len <= 0.0 || drawn <= 0.0 {
        return;
    }
    let end = len * drawn.clamp(0.0, 1.0);
    let step = (dash.on + dash.off).max(1.0);
    let mut at = 0.0;
    while at < end {
        let to = (at + dash.on).min(end);
        paint::line(
            surface,
            (a.0 + dx * at / len, a.1 + dy * at / len),
            (a.0 + dx * to / len, a.1 + dy * to / len),
            thick,
            color,
            alpha,
        );
        at += step;
    }
}

/// How a line between nodes is drawn.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Stroke {
    pub color: Rgb,
    pub alpha: u8,
    pub thick: f32,
    /// Dashed: planned, waiting, or a way back.
    pub dashed: bool,
    /// An arrow head at the end once the line is drawn there.
    pub arrow: bool,
}

impl Stroke {
    /// A quiet line in the look's hairline color.
    pub(in super::super) fn quiet(th: &ShellThemeV1) -> Self {
        Self {
            color: th.line,
            alpha: line_alpha(th),
            thick: 1.2,
            dashed: false,
            arrow: true,
        }
    }

    /// A line that carries what happens now, in `color`.
    pub(in super::super) fn strong(color: Rgb) -> Self {
        Self {
            color,
            alpha: 235,
            thick: 2.0,
            dashed: false,
            arrow: true,
        }
    }

    pub(in super::super) const fn dashed(self) -> Self {
        Self {
            dashed: true,
            ..self
        }
    }

    pub(in super::super) const fn bare(self) -> Self {
        Self {
            arrow: false,
            ..self
        }
    }

    /// With its strength scaled by `s`.
    pub(in super::super) fn faded(self, s: f32) -> Self {
        Self {
            alpha: (f32::from(self.alpha) * s.clamp(0.0, 1.0)) as u8,
            ..self
        }
    }
}

/// The path through `points`, drawn `drawn` (0.0 to 1.0) of its length
/// from the first, in `stroke`; the arrow head lands at the last point
/// once the path is drawn there.
pub(in super::super) fn path(
    surface: &mut Surface<'_>,
    points: &[(f32, f32)],
    stroke: Stroke,
    drawn: f32,
) {
    if points.len() < 2 || drawn <= 0.0 || stroke.alpha == 0 {
        return;
    }
    let th = surface.th;
    let total: f32 = points
        .windows(2)
        .map(|w| distance(w[0], w[1]))
        .sum::<f32>()
        .max(0.001);
    let mut left = total * drawn.clamp(0.0, 1.0);
    // A thick dashed line keeps gaps that read as gaps.
    let dash = {
        let k = (stroke.thick / 2.0).max(1.0);
        let d = Dash::of(&th);
        Dash {
            on: d.on * k,
            off: d.off * k,
        }
    };
    for w in points.windows(2) {
        let len = distance(w[0], w[1]);
        if left <= 0.0 || len <= 0.0 {
            continue;
        }
        let part = (left / len).min(1.0);
        let to = (
            w[0].0 + (w[1].0 - w[0].0) * part,
            w[0].1 + (w[1].1 - w[0].1) * part,
        );
        if stroke.dashed {
            dashed(
                surface,
                w[0],
                w[1],
                stroke.thick,
                stroke.color,
                stroke.alpha,
                dash,
                part,
            );
        } else {
            paint::line(surface, w[0], to, stroke.thick, stroke.color, stroke.alpha);
        }
        left -= len;
    }
    if stroke.arrow && drawn >= 1.0 {
        let n = points.len();
        arrow(
            surface,
            points[n - 1],
            points[n - 2],
            scaled(&th, 5) as f32,
            stroke.color,
            stroke.alpha,
        );
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    libm::sqrtf(dx * dx + dy * dy)
}

/// An arrow head with its tip at `tip`, pointing away from `from`.
pub(in super::super) fn arrow(
    surface: &mut Surface<'_>,
    tip: (f32, f32),
    from: (f32, f32),
    size: f32,
    color: Rgb,
    alpha: u8,
) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let len = libm::sqrtf(dx * dx + dy * dy);
    if len <= 0.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let back = (tip.0 - ux * size, tip.1 - uy * size);
    let (px, py) = (-uy * size * 0.55, ux * size * 0.55);
    paint::line(surface, tip, (back.0 + px, back.1 + py), 1.6, color, alpha);
    paint::line(surface, tip, (back.0 - px, back.1 - py), 1.6, color, alpha);
}

/// The middle of `r`'s side toward `toward`: where a line to it starts.
pub(in super::super) fn port(r: ShellRect, side: Side) -> (f32, f32) {
    match side {
        Side::Left => (r.x as f32, (r.y + r.h / 2) as f32),
        Side::Right => (r.right() as f32, (r.y + r.h / 2) as f32),
        Side::Top => ((r.x + r.w / 2) as f32, r.y as f32),
        Side::Bottom => ((r.x + r.w / 2) as f32, r.bottom() as f32),
    }
}

/// A side of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

// ---- motion ---------------------------------------------------------------------

/// Where item `at` of items that come one after another stands as the
/// state shows: how far below its place (pixels) and how strong. At rest
/// it is in its place.
pub(in super::super) fn appear(th: &ShellThemeV1, look: &PartLook, at: usize) -> (i32, f32) {
    if look.at_rest_now() || look.clock_ms == 0 || look.trying {
        return (0, 1.0);
    }
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    let t = ease_out(stagger::stagger(look.since_ms, at, STAGGER_MS, SHOW_MS));
    let (dy, strength) = stagger::rise(t, rise);
    (libm::roundf(dy) as i32, strength)
}

/// How long `count` items take to come in.
pub(in super::super) fn appear_ms(count: usize) -> u64 {
    stagger::stagger_total(count, STAGGER_MS, SHOW_MS)
}

/// How far a line that is drawn as its state shows is drawn: after `delay`
/// items of the stagger, over `SHOW_MS`, eased out.
pub(in super::super) fn drawn(look: &PartLook, delay: usize) -> f32 {
    if look.trying {
        return 1.0;
    }
    look.out(STAGGER_MS * delay as u64, SHOW_MS)
}

/// When lines drawn after `delay` items are drawn.
pub(in super::super) const fn drawn_ms(delay: usize) -> u64 {
    STAGGER_MS * delay as u64 + SHOW_MS
}

/// The node chosen in a sample to try (`value` is 1 + its place, 0 for
/// none), and how far the choice has come (eased).
pub(in super::super) fn chosen(look: &PartLook) -> (Option<usize>, f32) {
    if !look.trying {
        return (None, 1.0);
    }
    (
        usize::from(look.value).checked_sub(1),
        look.value_out(MOVE_MS),
    )
}

/// The node chosen before the last choice, while the choice moves.
pub(in super::super) fn was_chosen(look: &PartLook) -> Option<usize> {
    if !look.trying || look.value == look.was {
        return None;
    }
    usize::from(look.was).checked_sub(1)
}

/// The sample after control `control` of `count` was pressed: that node
/// chosen, or none when it already was.
pub(in super::super) fn choose(
    tried: &ShellPartsTryV1,
    control: u8,
    count: usize,
    now_ms: u64,
) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= count {
        return None;
    }
    let value = u16::from(control) + 1;
    let value = if tried.value == value { 0 } else { value };
    Some(tried.valued(value, now_ms))
}

/// How far control `control` of `look` is lit (0.0 to 1.0) and whether it
/// is held: the pointer's touch in a sample to try, and in a state's cell
/// the state's own touch on the first control.
pub(in super::super) fn touch(look: &PartLook, control: u8) -> (f32, bool) {
    if look.trying || look.touch.is_some() {
        return match look.touch_of(control) {
            Touch::Rest => (0.0, false),
            Touch::Hover => (1.0, false),
            Touch::Pressed => (1.0, true),
        };
    }
    if control != 0 {
        return (0.0, false);
    }
    match look.state {
        ShellPartStateV1::Hover => (look.out(0, TOUCH_MS), false),
        ShellPartStateV1::Pressed => (1.0, true),
        _ => (0.0, false),
    }
}

/// True while a graph part changes from frame to frame: while it comes in
/// (`enter_ms`), while a touch or a choice moves, and while the record says
/// work goes on (`works`: a ring turns then, nothing else).
pub(in super::super) fn moving(look: &PartLook, enter_ms: u64, works: bool) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS.max(enter_ms)),
        ShellPartStateV1::Running if works => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(enter_ms.max(kit::MARK_MS + MOVE_MS))
        }
        _ => look.within(enter_ms),
    }
}

/// How the work at one place stands, as its record says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Work {
    Waiting,
    Running,
    Done,
    Failed,
}

/// The ring or mark of work standing as `work` at (`cx`, `cy`), `size`
/// across, on a seat of `ground`: the ring turns only while the work goes
/// on and the state's clock runs; a mark is drawn when it ends.
pub(in super::super) fn work_mark(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    work: Work,
    look: &PartLook,
    ground: Rgb,
) {
    paint::fill_circle(surface, cx, cy, size / 2.0 + 2.0, ground, 255);
    let mut ended = *look;
    let spin = match work {
        Work::Waiting => Spin::Waiting,
        Work::Running => {
            let clock = (!look.at_rest_now() && look.clock_ms != 0 && !look.trying)
                .then_some(look.clock_ms);
            Spin::Turning(clock)
        }
        Work::Done | Work::Failed => {
            // Only a state that ends work draws its mark as it lands; in
            // the others the mark is simply there.
            let lands = matches!(
                look.state,
                ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed
            );
            if look.trying || !lands {
                ended.since_ms = REST;
            }
            ended.state = if work == Work::Done {
                ShellPartStateV1::Done
            } else {
                ShellPartStateV1::Failed
            };
            Spin::of(&ended)
        }
    };
    if work == Work::Waiting {
        paint::ring(
            surface,
            cx,
            cy,
            size / 2.0 - 1.0,
            1.2,
            surface.th.ink_dim,
            150,
        );
        return;
    }
    spinner::draw_ring(surface, cx, cy, size, spin);
}

/// The color a piece of work stands in: at work in the look's light, done
/// in the color of what is in order, failed in that of attention, and
/// waiting in the faint ink.
pub(in super::super) fn work_color(th: &ShellThemeV1, work: Work, live: Rgb) -> Rgb {
    match work {
        Work::Waiting => th.ink_dim,
        Work::Running => live,
        Work::Done => th.ok,
        Work::Failed => th.attention,
    }
}

/// The ground of a node lit by the pointer, `lit` of the way.
pub(in super::super) fn wash(lit: f32, held: bool) -> u8 {
    ((if held { 30.0 } else { 18.0 }) * lit.clamp(0.0, 1.0)) as u8
}

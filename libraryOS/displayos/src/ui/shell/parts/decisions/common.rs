//! Drawing the decisions group's parts share: a part's head with its tag,
//! a button as a part's control, words cut with an ellipsis, rows that come
//! one after another, a node of a diagram and the lines between nodes, the
//! signs of a line added or taken out, the mark of how a piece of work
//! stands, and who did a thing. They are here, in the group's own file,
//! until the foundation takes them into `kit.rs` (several are copies of the
//! runs group's, which the foundation will make one).

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, RISE_PX, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS, ease_out,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::badge::{self, Tag};
use super::super::base::spinner::{self, Spin};
use super::super::motion::stagger;
use super::super::{PartLook, REST, ShellPartStateV1, ShellPartsTryV1, kit, scaled};
use crate::ui::text::vector::VectorTextStyle;

// ---- controls -----------------------------------------------------------------------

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

/// The shell's button (`widgets::button`) as control `control` of a part.
pub(in super::super) fn button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    control: u8,
    words: &str,
    level: ButtonLevel,
) {
    let (lit, pressed) = touch(look, control);
    widgets::button(surface, r, words, level, lit, pressed);
}

/// A button that cannot be pressed now: a faint outline and dim words.
pub(in super::super) fn button_off(surface: &mut Surface<'_>, r: ShellRect, words: &str) {
    let th = surface.th;
    paint::stroke_round_rect(
        surface,
        r,
        widgets::BUTTON_RADIUS,
        th.line,
        th.line_alpha.max(40) / 2,
    );
    let style = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
    let w = paint::measure(words, style).min(r.w - 4);
    let _ = paint::text(
        surface,
        r.x + (r.w - w) / 2,
        th.text_top(r.y + r.h / 2, widgets::BUTTON_TEXT_PX),
        style,
        words,
        w + 1,
    );
}

/// How high a small button of a part is.
pub(in super::super) fn button_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

/// A small button saying `words` with its right end at `right` and its top
/// at `y`.
pub(in super::super) fn button_at(th: &ShellThemeV1, right: i32, y: i32, words: &str) -> ShellRect {
    let w = widgets::button_width(th, words);
    ShellRect {
        x: right - w,
        y,
        w,
        h: button_h(th),
    }
}

/// The washed ground of a row the pointer is on, `lit` of the way.
pub(in super::super) fn row_wash(surface: &mut Surface<'_>, r: ShellRect, lit: f32, pressed: bool) {
    let th = surface.th;
    let wash = if pressed { 26.0 } else { 14.0 } * lit.clamp(0.0, 1.0);
    if wash > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash as u8);
    }
}

// ---- words ----------------------------------------------------------------------------

/// Draws `s` from `x` with its line box top at `y` in at most `room`: cut
/// with an ellipsis where it no longer fits. Returns how wide it was drawn.
pub(in super::super) fn text_fit(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) -> i32 {
    if room <= 0 {
        return 0;
    }
    if paint::measure(s, style) <= room {
        return paint::text(surface, x, y, style, s, room + 1);
    }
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
    let w = paint::text(surface, x, y, style, head, room);
    let _ = paint::text(surface, x + w, y, style, "…", (room - w).max(0) + 1);
    w + dots
}

/// `s` fitted to `room` and drawn so that it ends at `right`.
pub(in super::super) fn text_fit_right(
    surface: &mut Surface<'_>,
    right: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) -> i32 {
    let w = paint::measure(s, style).min(room.max(0));
    text_fit(surface, right - w, y, style, s, w)
}

/// `s` fitted to `room` and drawn in the middle of `x`..`x + room`.
pub(in super::super) fn text_mid(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    room: i32,
) -> i32 {
    let w = paint::measure(s, style).min(room.max(0));
    text_fit(surface, x + (room - w) / 2, y, style, s, w)
}

/// Words that make way for others in `clip`, `t` (eased) of the way: the
/// old ones go up and fade, the new ones come up into their place.
pub(in super::super) fn swap_words(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    old: Option<&str>,
    new: &str,
    style: VectorTextStyle,
    t: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    kit::text_swap(
        surface,
        clip,
        x,
        y,
        old.filter(|o| *o != new).map(|o| (o, style)),
        (new, style),
        t,
        travel,
        ground,
    );
}

/// The style of numbers, hashes and paths: every digit as wide as the
/// others.
pub(in super::super) fn mono(th: &ShellThemeV1, px: u16, color: Rgb) -> VectorTextStyle {
    kit::digits(th.text(px, color))
}

// ---- rows that come ---------------------------------------------------------------

/// Where row `at` of rows that come one after another stands `since_ms`
/// after they began to come: how far below its place (pixels) and how
/// strong. At rest it is in its place. Rows of words move along `ease_out`
/// only: a spring makes words shimmer on a recording.
pub(in super::super) fn coming(
    th: &ShellThemeV1,
    look: &PartLook,
    since_ms: u64,
    at: usize,
) -> (i32, f32) {
    if since_ms == REST || look.clock_ms == 0 {
        return (0, 1.0);
    }
    let rise = RISE_PX * th.font_scale as f32 / 100.0;
    let t = ease_out(stagger::stagger(since_ms, at, STAGGER_MS, SHOW_MS));
    let (dy, strength) = stagger::rise(t, rise);
    (libm::roundf(dy) as i32, strength)
}

/// How long `count` rows take to come.
pub(in super::super) fn coming_ms(count: usize) -> u64 {
    stagger::stagger_total(count, STAGGER_MS, SHOW_MS)
}

// ---- the head ---------------------------------------------------------------------

/// How high a part's head is.
pub(in super::super) fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// A part's head along the top of `r`: its title, and a faint note at the
/// right (left out when a tag stands there: `tag_w` is its room). Returns
/// the middle of the head's line.
pub(in super::super) fn head(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    note: Option<&str>,
    tag_w: i32,
) -> i32 {
    let th = surface.th;
    let cy = r.y + scaled(&th, 8);
    let title_style = th.text(12, th.ink).semibold();
    let gap = scaled(&th, 10);
    let note_w = note.map_or(0, |n| paint::measure(n, th.text(11, th.ink_faint)));
    let right = r.right() - tag_w - if tag_w > 0 { gap } else { 0 };
    let title_room = (right - r.x - note_w.min(r.w / 2) - gap).max(r.w / 3);
    let tw = text_fit(
        surface,
        r.x,
        th.text_top(cy, 12),
        title_style,
        title,
        title_room,
    );
    if let Some(note) = note {
        let room = right - (r.x + tw + gap);
        if room > scaled(&th, 24) {
            let _ = text_fit_right(
                surface,
                right,
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                note,
                room,
            );
        }
    }
    cy
}

/// A tag at the right of the head of `r`, changing from the tag of the
/// state the look came from. A sample to try that did not change its state
/// (`from` is `None`) has nothing landing: its tag's mark is drawn whole,
/// however long ago the sample was shown again, so the sample does not
/// move where its part says it rests (the parts view would leave a frame of
/// the mark on the way).
pub(in super::super) fn head_tag(
    surface: &mut Surface<'_>,
    r: ShellRect,
    cy: i32,
    look: &PartLook,
    now: &Tag<'_>,
    before: Option<&Tag<'_>>,
) {
    let landing = if look.trying && look.from.is_none() {
        1.0
    } else {
        kit::mark_drawn(look)
    };
    badge::draw_tag(
        surface,
        r.right(),
        cy,
        now,
        before.filter(|b| b.words != now.words),
        look.out(0, MOVE_MS),
        landing,
        look.ground,
    );
}

/// How wide `tag` is.
pub(in super::super) fn tag_w(th: &ShellThemeV1, tag: &Tag<'_>) -> i32 {
    badge::width(th, tag)
}

// ---- marks of how a piece of work stands ---------------------------------------------

/// How a step, a node or a row of a record stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Stand {
    /// Not reached.
    Ahead,
    /// At work: its ring turns while the look moves.
    At,
    /// Ended well.
    Ok,
    /// Ended without doing what was asked.
    Wrong,
    /// Left out, or ruled out.
    Out,
    /// Waiting for a person: still, never turning.
    Waits,
}

/// The mark of `stand`, `size` across round (`cx`, `cy`): a faint ring
/// ahead, a turning ring at work, a check or a cross drawn `drawn` of the
/// way when it ended, a short dash when it was left out.
pub(in super::super) fn stand_mark(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    stand: Stand,
    look: &PartLook,
    drawn: f32,
) {
    let th = surface.th;
    match stand {
        Stand::Ahead => {
            let track = th.line_alpha.saturating_mul(2).clamp(40, 90);
            paint::ring(surface, cx, cy, size / 2.0 - 1.0, 1.2, th.line, track);
        }
        Stand::At => {
            let spin = Spin::Turning(look.moves().then_some(look.clock_ms));
            spinner::draw_ring(surface, cx, cy, size, spin);
        }
        Stand::Ok | Stand::Wrong => {
            let which = if stand == Stand::Ok {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            let s = size + 2.0;
            kit::mark(
                surface,
                cx - s / 2.0,
                cy - s / 2.0,
                s,
                which,
                drawn,
                spinner::mark_color(&th, which),
            );
        }
        Stand::Waits => {
            paint::ring(surface, cx, cy, size / 2.0 - 1.0, 1.4, th.attention, 220);
            paint::fill_circle(surface, cx, cy, size / 6.0, th.attention, 230);
        }
        Stand::Out => {
            let half = size * 0.3;
            paint::line(
                surface,
                (cx - half, cy),
                (cx + half, cy),
                1.4,
                th.ink_faint,
                200,
            );
        }
    }
}

// ---- nodes and lines --------------------------------------------------------------------

/// A node of a diagram: a rounded box on the card's color with `words`
/// fitted inside it, outlined in `edge`, washed `wash` of its edge's color.
pub(in super::super) fn node(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    ink: Rgb,
    edge: (Rgb, u8),
    wash: u8,
) {
    let th = surface.th;
    let radius = scaled(&th, 5).min(r.h / 2);
    paint::fill_round_rect(surface, r, radius, th.card, 255);
    if wash > 0 {
        paint::fill_round_rect(surface, r, radius, edge.0, wash);
    }
    paint::stroke_round_rect(surface, r, radius, edge.0, edge.1);
    let style = th.text(11, ink);
    let pad = scaled(&th, 6);
    let _ = text_mid(
        surface,
        r.x + pad,
        th.text_top(r.y + r.h / 2, 11),
        style,
        words,
        r.w - pad * 2,
    );
}

/// A line from `a` to `b` drawn `t` (0.0 to 1.0) of the way from `a`.
pub(in super::super) fn line_part(
    surface: &mut Surface<'_>,
    a: (f32, f32),
    b: (f32, f32),
    t: f32,
    thick: f32,
    color: Rgb,
    alpha: u8,
) {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || alpha == 0 {
        return;
    }
    let end = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    paint::line(surface, a, end, thick, color, alpha);
}

/// A line from `a` to `b` that goes across, then up or down, then across
/// again, turning half way between them, drawn `t` of its length from `a`:
/// what joins two nodes side by side without crossing them.
pub(in super::super) fn elbow(
    surface: &mut Surface<'_>,
    a: (f32, f32),
    b: (f32, f32),
    t: f32,
    thick: f32,
    color: Rgb,
    alpha: u8,
) {
    let mid = libm::roundf((a.0 + b.0) / 2.0);
    let points = [a, (mid, a.1), (mid, b.1), b];
    path(surface, &points, t, thick, color, alpha);
}

/// The path through `points` drawn `t` of its length from its start.
pub(in super::super) fn path(
    surface: &mut Surface<'_>,
    points: &[(f32, f32)],
    t: f32,
    thick: f32,
    color: Rgb,
    alpha: u8,
) {
    let total: f32 = points
        .windows(2)
        .map(|p| libm::fabsf(p[1].0 - p[0].0) + libm::fabsf(p[1].1 - p[0].1))
        .sum();
    let mut left = total * t.clamp(0.0, 1.0);
    for pair in points.windows(2) {
        if left <= 0.0 {
            break;
        }
        let len = libm::fabsf(pair[1].0 - pair[0].0) + libm::fabsf(pair[1].1 - pair[0].1);
        if len <= 0.0 {
            continue;
        }
        line_part(surface, pair[0], pair[1], left / len, thick, color, alpha);
        left -= len;
    }
}

/// A small arrow head at `tip` pointing along (`dx`, `dy`).
pub(in super::super) fn arrow_head(
    surface: &mut Surface<'_>,
    tip: (f32, f32),
    (dx, dy): (f32, f32),
    size: f32,
    color: Rgb,
    alpha: u8,
) {
    let len = libm::sqrtf(dx * dx + dy * dy).max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let back = (tip.0 - ux * size, tip.1 - uy * size);
    let side = (-uy * size * 0.55, ux * size * 0.55);
    paint::line(
        surface,
        tip,
        (back.0 + side.0, back.1 + side.1),
        1.3,
        color,
        alpha,
    );
    paint::line(
        surface,
        tip,
        (back.0 - side.0, back.1 - side.1),
        1.3,
        color,
        alpha,
    );
}

/// The middle of `r`'s left or right side.
pub(in super::super) fn side(r: ShellRect, right: bool) -> (f32, f32) {
    (
        (if right { r.right() } else { r.x }) as f32,
        r.y as f32 + r.h as f32 / 2.0,
    )
}

/// The middle of `r`'s top or bottom.
pub(in super::super) fn end(r: ShellRect, bottom: bool) -> (f32, f32) {
    (
        r.x as f32 + r.w as f32 / 2.0,
        (if bottom { r.bottom() } else { r.y }) as f32,
    )
}

/// The line between nodes at rest: the look's line, a little stronger.
pub(in super::super) fn rest_line(th: &ShellThemeV1) -> (Rgb, u8) {
    (th.line, th.line_alpha.saturating_mul(3).clamp(60, 120))
}

// ---- added and taken out ------------------------------------------------------------

/// A line of a change: added, taken out, or left as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Sign {
    Added,
    Removed,
    Same,
}

impl Sign {
    /// The color of the sign: never the only thing that tells them apart.
    pub(in super::super) fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Added => th.ok,
            Self::Removed => th.attention,
            Self::Same => th.ink_faint,
        }
    }
}

/// The sign of a line, `size` across round (`cx`, `cy`): a plus for a line
/// added, a minus for one taken out, nothing for one left as it was.
pub(in super::super) fn sign(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    which: Sign,
    strength: f32,
) {
    let th = surface.th;
    let color = which.color(&th);
    let alpha = (255.0 * strength.clamp(0.0, 1.0)) as u8;
    let half = size / 2.0;
    let thick = (size / 5.0).max(1.2);
    match which {
        Sign::Added => {
            paint::line(
                surface,
                (cx - half, cy),
                (cx + half, cy),
                thick,
                color,
                alpha,
            );
            paint::line(
                surface,
                (cx, cy - half),
                (cx, cy + half),
                thick,
                color,
                alpha,
            );
        }
        Sign::Removed => {
            paint::line(
                surface,
                (cx - half, cy),
                (cx + half, cy),
                thick,
                color,
                alpha,
            );
        }
        Sign::Same => {}
    }
}

/// "+41 −12" drawn from `x` with the line box top at `y`; returns how wide.
pub(in super::super) fn counts(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    px: u16,
    added: u32,
    removed: u32,
) -> i32 {
    let th = surface.th;
    let a = super::super::super::format::text(format_args!("+{added}"));
    let r = super::super::super::format::text(format_args!("−{removed}"));
    let style_a = mono(&th, px, th.ok);
    let style_r = mono(&th, px, th.attention);
    let w1 = paint::text(surface, x, y, style_a, a.as_str(), 200);
    let gap = scaled(&th, 5);
    let w2 = paint::text(surface, x + w1 + gap, y, style_r, r.as_str(), 200);
    w1 + gap + w2
}

/// How wide `counts` draws.
pub(in super::super) fn counts_w(th: &ShellThemeV1, px: u16, added: u32, removed: u32) -> i32 {
    let a = super::super::super::format::text(format_args!("+{added}"));
    let r = super::super::super::format::text(format_args!("−{removed}"));
    paint::measure(a.as_str(), mono(th, px, th.ok))
        + scaled(th, 5)
        + paint::measure(r.as_str(), mono(th, px, th.attention))
}

/// A track `r` with `fraction` of it filled in `color`.
pub(in super::super) fn bar(
    surface: &mut Surface<'_>,
    r: ShellRect,
    fraction: f32,
    color: Rgb,
    alpha: u8,
) {
    let th = surface.th;
    let radius = (r.h / 2).max(1);
    paint::fill_round_rect(surface, r, radius, th.line, th.line_alpha.max(18));
    let w = libm::roundf(r.w as f32 * fraction.clamp(0.0, 1.0)) as i32;
    if w > 0 {
        paint::fill_round_rect(surface, ShellRect { w, ..r }, radius, color, alpha);
    }
}

// ---- who --------------------------------------------------------------------------

/// Who did a thing on Kagiroi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Who {
    /// The person at the screen.
    Me,
    /// Claude Code in the guest.
    Guest,
    /// Claude on the host.
    Host,
    /// Kagiroi itself.
    System,
}

impl Who {
    pub(in super::super) const fn short(self) -> &'static str {
        match self {
            Self::Me => "本人",
            Self::Guest => "ゲストの Claude",
            Self::Host => "ホストの Claude",
            Self::System => "Kagiroi",
        }
    }

    /// The color of its dot. Words stay in the inks.
    pub(in super::super) const fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Me => th.ink_soft,
            Self::Guest => th.brand,
            Self::Host => th.brand_low,
            Self::System => th.ok,
        }
    }
}

/// A small round dot of `color` at (`cx`, `cy`), `strength` of the way in.
pub(in super::super) fn dot(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Rgb,
    strength: f32,
) {
    if strength > 0.0 {
        paint::fill_circle(
            surface,
            cx,
            cy,
            radius,
            color,
            (255.0 * strength.clamp(0.0, 1.0)) as u8,
        );
    }
}

// ---- the sample to try ------------------------------------------------------------

/// The look of a sample to try whose work, once started (`Running`), ends
/// by itself after `work_ms`: in `Done`, or in `Failed` when `fails` says
/// so for the sample's value.
pub(in super::super) fn ending_look(
    tried: &ShellPartsTryV1,
    now_ms: u64,
    work_ms: u64,
    fails: bool,
) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        let end = if fails {
            ShellPartStateV1::Failed
        } else {
            ShellPartStateV1::Done
        };
        if look.at_rest_now() {
            look.state = end;
            look.from = None;
        } else if look.since_ms >= work_ms {
            look.state = end;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= work_ms;
        }
    }
    look
}

/// How far a change of the sample's value has come, 0.0 to 1.0 along
/// `ease_out` over `MOVE_MS`, for a sample to try; 1.0 otherwise.
pub(in super::super) fn value_t(look: &PartLook) -> f32 {
    if look.trying {
        look.value_out(MOVE_MS)
    } else {
        1.0
    }
}

/// The value a sample showed before its last change, while that change
/// plays.
pub(in super::super) fn was(look: &PartLook) -> Option<u16> {
    (look.trying && look.value_since_ms != REST && look.clock_ms != 0 && look.value != look.was)
        .then_some(look.was)
}

// ---- a spring of the sample to try ------------------------------------------------

/// Where the sample's spring stands, in the part's units, its unit drawn
/// `unit_px` pixels: `untouched` until a press first sets it going, and
/// where it goes once it stays within a pixel of it (its last swings would
/// only flip a pixel there and back, `kit::spring_settled`).
pub(in super::super) fn spring_at(look: &PartLook, untouched: f32, unit_px: f32) -> f32 {
    if look.spring.at_ms == 0 {
        untouched
    } else {
        look.spring_settled(unit_px).0
    }
}

/// True while the sample's spring moves, its unit drawn `unit_px` pixels.
pub(in super::super) fn spring_moving(look: &PartLook, unit_px: f32) -> bool {
    look.spring.at_ms != 0
        && look.clock_ms != 0
        && look.clock_ms < super::super::kit::spring_rest_ms(&look.spring, unit_px)
}

/// The sample's spring sent to `to` at `now_ms`: from `untouched` when it
/// was never set going.
pub(in super::super) fn spring_to(
    tried: &ShellPartsTryV1,
    untouched: f32,
    to: f32,
    now_ms: u64,
) -> super::super::motion::spring::Spring {
    let base = if tried.spring_at_ms == 0 {
        super::super::motion::spring::Spring::at_rest(untouched)
    } else {
        tried.spring()
    };
    base.retarget(super::super::SPRING, to, now_ms.max(1))
}

/// A band under a row or a column that a spring moves: `r` is where it
/// stands, to a part of a pixel along `y` (rows) when `rows`, else along
/// `x`; its edges are as strong as it covers them, so it glides without
/// stepping a pixel back and forth.
pub(in super::super) fn band(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    at: f32,
    size: f32,
    rows: bool,
    color: Rgb,
    alpha: u8,
) {
    kit::inside(surface, clip, |surface, clip| {
        // Where it starts along the way it moves, and how long it is the
        // other way.
        let (start, len) = if rows {
            (clip.y as f32 + at, clip.w)
        } else {
            (clip.x as f32 + at, clip.h)
        };
        let (first, last) = (libm::ceilf(start) as i32, libm::floorf(start + size) as i32);
        let whole = |a: i32, b: i32| {
            if rows {
                ShellRect {
                    x: clip.x,
                    y: a,
                    w: len,
                    h: b - a,
                }
            } else {
                ShellRect {
                    x: a,
                    y: clip.y,
                    w: b - a,
                    h: len,
                }
            }
        };
        if last > first {
            paint::blend_rect(surface, whole(first, last), color, alpha);
        }
        for (p, cover) in [
            (first - 1, first as f32 - start),
            (last, start + size - last as f32),
        ] {
            if cover > 0.0 {
                paint::blend_rect(
                    surface,
                    whole(p, p + 1),
                    color,
                    (f32::from(alpha) * cover) as u8,
                );
            }
        }
    });
}

// ---- the line at the foot ------------------------------------------------------------

/// How high the line at a part's foot is.
pub(in super::super) fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// The line at the foot of `r`, from `x` to `right`, in `style`: `new`,
/// coming up in place of `old` `t` (eased) of the way.
pub(in super::super) fn foot(
    surface: &mut Surface<'_>,
    r: ShellRect,
    x: i32,
    right: i32,
    old: Option<&str>,
    new: &str,
    style: VectorTextStyle,
    t: f32,
    ground: Rgb,
) {
    let th = surface.th;
    let ly = r.bottom() - scaled(&th, 9);
    let clip = ShellRect {
        x,
        y: ly - scaled(&th, 9),
        w: (right - x).max(0),
        h: scaled(&th, 18),
    };
    // Words longer than the room are cut with an ellipsis, both of them.
    let room = clip.w;
    let fit = |s: &str| -> bool { paint::measure(s, style) <= room };
    if fit(new) && old.is_none_or(fit) {
        swap_words(
            surface,
            clip,
            x,
            th.text_top(ly, style_px(&th, style)),
            old,
            new,
            style,
            t,
            ground,
        );
    } else {
        let _ = text_fit(
            surface,
            x,
            th.text_top(ly, style_px(&th, style)),
            style,
            new,
            room,
        );
    }
}

/// The size a style was asked for at the look's scale, for `text_top`.
fn style_px(th: &ShellThemeV1, style: VectorTextStyle) -> u16 {
    ((u32::from(style.px) * 100 + th.font_scale as u32 / 2) / th.font_scale.max(1) as u32) as u16
}

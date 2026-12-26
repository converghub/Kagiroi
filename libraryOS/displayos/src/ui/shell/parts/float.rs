//! What surfaces that float over the shell share, made by the overlay group
//! for its dialog, menus, popover and pickers and moved here for every
//! group: where a surface goes beside its anchor and when it turns to the
//! other side (`place`), how far it is open on its spring (`open_at`,
//! `swing`, `sent`, `settled`, `drift`), the layer it is drawn in at a
//! strength (`layer`) and cut to a rectangle (`clipped`), its sheet with the
//! arrow (`float`), the keys a sample is worked with (`draw_keys`), the
//! press beside it that closes it (`outside`), a small button, and the
//! line that says what came of a change (`result_line`).
//!
//! On a draw list a layer is laid at its strength by the list's opacity,
//! brush by brush (`layer`).

extern crate alloc;

use super::super::layout::ShellRect;
use super::super::motion::{MOVE_MS, SPRING_REST_PX, SPRING_REST_PX_PER_S, TICKER_MS};
use super::super::paint::{self, Rgb, Surface};
use super::super::theme::ShellThemeV1;
use super::super::widgets::{self, ButtonLevel, Touch};
use super::motion::spring::Spring;
use super::{PartLook, REST, SPRING, kit, scaled};

// ---- where a floating surface goes ------------------------------------------

/// The side of its anchor a floating surface stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Below,
    Above,
    Right,
    Left,
}

impl Side {
    pub(super) const fn opposite(self) -> Self {
        match self {
            Self::Below => Self::Above,
            Self::Above => Self::Below,
            Self::Right => Self::Left,
            Self::Left => Self::Right,
        }
    }

    /// One step away from the anchor.
    const fn away(self) -> (i32, i32) {
        match self {
            Self::Below => (0, 1),
            Self::Above => (0, -1),
            Self::Right => (1, 0),
            Self::Left => (-1, 0),
        }
    }

    const fn across(self) -> bool {
        matches!(self, Self::Below | Self::Above)
    }
}

/// How a surface lines up with its anchor along the side it stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Align {
    /// Its start at the anchor's start (left, or top).
    Start,
    Center,
    /// Its end at the anchor's end (right, or bottom).
    End,
}

/// Where a surface `w` x `h` goes beside `anchor`, `gap` away, inside
/// `room`: on `prefer`'s side when it fits there, else on the other side
/// when that has more room. Along the side it lines up as `align` says
/// and is moved back inside `room` as far as it fits. Returns where it
/// goes and the side it took.
pub(super) fn place(
    anchor: ShellRect,
    (w, h): (i32, i32),
    room: ShellRect,
    prefer: Side,
    align: Align,
    gap: i32,
) -> (ShellRect, Side) {
    let space = |side: Side| match side {
        Side::Below => room.bottom() - anchor.bottom() - gap,
        Side::Above => anchor.y - gap - room.y,
        Side::Right => room.right() - anchor.right() - gap,
        Side::Left => anchor.x - gap - room.x,
    };
    let need = |side: Side| if side.across() { h } else { w };
    let side = if space(prefer) < need(prefer) && space(prefer.opposite()) > space(prefer) {
        prefer.opposite()
    } else {
        prefer
    };
    let lined = |start: i32, len: i32, size: i32, lo: i32, hi: i32| {
        let at = match align {
            Align::Start => start,
            Align::Center => start + (len - size) / 2,
            Align::End => start + len - size,
        };
        at.min(hi - size).max(lo)
    };
    let rect = match side {
        Side::Below | Side::Above => ShellRect {
            x: lined(anchor.x, anchor.w, w, room.x, room.right()),
            y: if side == Side::Below {
                anchor.bottom() + gap
            } else {
                anchor.y - gap - h
            },
            w,
            h,
        },
        Side::Right | Side::Left => ShellRect {
            x: if side == Side::Right {
                anchor.right() + gap
            } else {
                anchor.x - gap - w
            },
            y: lined(anchor.y, anchor.h, h, room.y, room.bottom()),
            w,
            h,
        },
    };
    (rect, side)
}

// ---- how far it is open --------------------------------------------------------

/// A surface is open at rest when its spring is this close to where it
/// goes and this slow: the pixels' bounds over the pixels it travels.
const OPEN_NEAR: f32 = SPRING_REST_PX / DRIFT_PX;
const OPEN_SLOW: f32 = SPRING_REST_PX_PER_S / DRIFT_PX;
/// How far a surface travels out of its anchor as it opens, and the
/// pixels the spring's rest is measured in (its strength goes 0 to 255
/// over the same way, so a fortieth of a step is under a level of it).
const DRIFT_PX: f32 = super::super::motion::DRIFT_PX;

/// How far open a surface is at `now_ms` on its `spring` (0.0 shut, 1.0
/// open, a little past on its way): exactly where it goes once at rest,
/// and with the clock stopped (`now_ms` 0).
pub(super) fn open_at(spring: Spring, now_ms: u64) -> f32 {
    if now_ms == 0 || spring.resting(SPRING, now_ms, OPEN_NEAR, OPEN_SLOW) {
        spring.to
    } else {
        spring.position(SPRING, now_ms)
    }
}

/// True while a surface on `spring` still moves at `now_ms`.
pub(super) fn swinging(spring: Spring, now_ms: u64) -> bool {
    now_ms != 0 && !spring.resting(SPRING, now_ms, OPEN_NEAR, OPEN_SLOW)
}

/// `spring` sent to open (`open`) or shut at `at_ms`, from where it stands
/// then at the speed it has: turned back on its way, it goes back from
/// there.
pub(super) fn sent(spring: Spring, open: bool, at_ms: u64) -> Spring {
    spring.retarget(SPRING, if open { 1.0 } else { 0.0 }, at_ms)
}

/// The spring of a surface that opens (`open`) or shuts `delay_ms` into a
/// state, from all the way the other way: what a state's cell plays.
fn swing_spring(open: bool, delay_ms: u64) -> Spring {
    let (from, to) = if open { (0.0, 1.0) } else { (1.0, 0.0) };
    Spring {
        from,
        speed: 0.0,
        to,
        at_ms: delay_ms,
    }
}

/// How far open a surface is in `look`, which opens it (`open`) or shuts
/// it `delay_ms` after the state began; where it goes at rest.
pub(super) fn swing(look: &PartLook, open: bool, delay_ms: u64) -> f32 {
    if look.at_rest_now() || look.clock_ms == 0 {
        return if open { 1.0 } else { 0.0 };
    }
    open_at(swing_spring(open, delay_ms), look.since_ms.max(1))
}

/// True while `swing` still moves.
pub(super) fn swing_moving(look: &PartLook, open: bool, delay_ms: u64) -> bool {
    look.moves() && swinging(swing_spring(open, delay_ms), look.since_ms.max(1))
}

/// How strong a surface `t` open on its spring is drawn: all there near
/// open and nothing near shut, so that the spring's small swing about
/// where it goes (a few hundredths) does not make it flicker in strength.
/// Where it stands still follows the spring.
pub(super) fn settled(t: f32) -> f32 {
    ((t - SETTLE) / (1.0 - 2.0 * SETTLE)).clamp(0.0, 1.0)
}

/// How far from open or shut a surface counts as there (`settled`).
const SETTLE: f32 = 0.03;

/// The pixels a surface stands back toward its anchor when it is `t`
/// open, in the look `th`.
pub(super) fn drift(th: &ShellThemeV1, t: f32) -> i32 {
    libm::roundf(DRIFT_PX * th.font_scale as f32 / 100.0 * (1.0 - t)) as i32
}

// ---- drawing at a strength ---------------------------------------------------------

/// Draws `f` over what is on `surface` as a layer at `strength` (0.0 to
/// 1.0). `f` draws inside `region` only. On a draw list, which cannot lay a
/// layer over, it is drawn whole once it is half there.
pub(super) fn layer(
    surface: &mut Surface<'_>,
    region: ShellRect,
    strength: f32,
    f: impl FnOnce(&mut Surface<'_>),
) {
    let a = libm::roundf(strength.clamp(0.0, 1.0) * 255.0) as u32;
    if a == 0 {
        return;
    }
    if a == 255 {
        f(surface);
        return;
    }
    // A draw list lays it at the strength by its opacity: every brush
    // drawn in the layer is laid that much weaker.
    if let Some(scene) = surface.scene.as_mut() {
        let before = scene.set_opacity(255);
        let _ = scene.set_opacity(((u32::from(before) * a + 127) / 255) as u8);
        f(surface);
        if let Some(scene) = surface.scene.as_mut() {
            let _ = scene.set_opacity(before);
        }
        return;
    }
    let Some((x0, y0, x1, y1)) = paint::clipped(surface, surface.place(region)) else {
        return;
    };
    let (stride, _) = surface.pixels();
    let (w, h) = (x1 - x0, y1 - y0);
    let mut before = alloc::vec::Vec::new();
    if before.try_reserve_exact(w * h).is_err() {
        return;
    }
    for y in 0..h {
        let row = (y0 + y) * stride + x0;
        before.extend_from_slice(&surface.buf[row..row + w]);
    }
    f(surface);
    for y in 0..h {
        let row = (y0 + y) * stride + x0;
        for x in 0..w {
            let was = before[y * w + x];
            let now = surface.buf[row + x];
            if was != now {
                surface.buf[row + x] = over(was, now, a);
            }
        }
    }
}

/// Runs `f`, which draws in the surface's own coordinates, and keeps only
/// what it drew inside `clip` (`kit::inside` hands its closure a surface of
/// its own coordinates instead). On a draw list, inside a clip.
pub(super) fn clipped(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    f: impl FnOnce(&mut Surface<'_>),
) {
    if surface.scene.is_some() || surface.map.is_some() {
        surface.inside(clip, f);
        return;
    }
    let mut saved = alloc::vec::Vec::new();
    if saved.try_reserve_exact(surface.buf.len()).is_err() {
        return;
    }
    saved.extend_from_slice(surface.buf);
    f(surface);
    let w = surface.w as i32;
    for (at, px) in surface.buf.iter_mut().enumerate() {
        let (x, y) = (at as i32 % w, at as i32 / w);
        if !clip.contains(x, y) {
            *px = saved[at];
        }
    }
}

/// `now` laid over `was` at `a` out of 255.
fn over(was: u32, now: u32, a: u32) -> u32 {
    let inv = 255 - a;
    let ch = |v: u32, s: u32| (v >> s) & 0xFF;
    let mix = |s: u32| (ch(was, s) * inv + ch(now, s) * a + 127) / 255;
    0xFF00_0000 | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

// ---- the floating sheet ---------------------------------------------------------

/// How far an arrow stands out of its sheet, and how wide it is at the
/// sheet, at the look's normal text size.
const ARROW: i32 = 6;
const ARROW_W: i32 = 14;
/// How far a sheet's shadow reaches past it (`widgets::sheet`).
const SHADOW: i32 = 12;

/// The room `float` draws in for a sheet in `rect`: its shadow and arrow.
pub(super) fn float_room(th: &ShellThemeV1, rect: ShellRect) -> ShellRect {
    kit::grown(rect, SHADOW + scaled(th, ARROW))
}

/// A floating sheet that stands on `side` of its anchor, `t` open (on its
/// spring): drawn back toward the anchor by what is still to go and at
/// that strength, with an arrow whose tip is at `arrow` along the side that
/// faces the anchor, when it has one. `content` draws what the sheet holds
/// in the sheet as it stands.
pub(super) fn float(
    surface: &mut Surface<'_>,
    rect: ShellRect,
    side: Side,
    t: f32,
    arrow: Option<i32>,
    content: impl FnOnce(&mut Surface<'_>, ShellRect),
) {
    if t <= 0.0 {
        return;
    }
    let th = surface.th;
    let back = drift(&th, t);
    let (dx, dy) = side.away();
    let at = ShellRect {
        x: rect.x - dx * back,
        y: rect.y - dy * back,
        ..rect
    };
    let room = kit::grown(float_room(&th, rect), back.abs());
    let arrow = arrow.map(|tip| {
        if side.across() {
            tip - dx * back
        } else {
            tip - dy * back
        }
    });
    layer(surface, room, settled(t), |surface| {
        widgets::sheet(surface, at);
        if let Some(tip) = arrow {
            draw_arrow(surface, at, side, tip);
        }
        content(surface, at);
    });
}

/// The arrow of a sheet in `at` toward its anchor on `side`'s far edge,
/// its tip at `tip` along that edge: the sheet's body with its outline on
/// the two slanted sides.
fn draw_arrow(surface: &mut Surface<'_>, at: ShellRect, side: Side, tip: i32) {
    let th = surface.th;
    let len = scaled(&th, ARROW);
    let half = scaled(&th, ARROW_W) / 2;
    let edge_alpha = th.line_alpha.max(40);
    // Where the arrow meets the sheet (the edge toward the anchor) and
    // which way it points.
    let (base, toward) = match side {
        Side::Below => (at.y, -1),
        Side::Above => (at.bottom() - 1, 1),
        Side::Right => (at.x, -1),
        Side::Left => (at.right() - 1, 1),
    };
    let lo = if side.across() {
        at.x + th.radius() + half
    } else {
        at.y + th.radius() + half
    };
    let hi = if side.across() {
        at.right() - th.radius() - half
    } else {
        at.bottom() - th.radius() - half
    };
    if hi < lo {
        return;
    }
    let tip = tip.clamp(lo, hi);
    // Rows (or columns) of the body from the edge out to the tip, each a
    // little narrower: the edge's own row covers the sheet's outline.
    for step in 0..=len {
        let w = half * (len - step) / len.max(1);
        let along = base + toward * step;
        let r = if side.across() {
            ShellRect {
                x: tip - w,
                y: along,
                w: w * 2 + 1,
                h: 1,
            }
        } else {
            ShellRect {
                x: along,
                y: tip - w,
                w: 1,
                h: w * 2 + 1,
            }
        };
        paint::fill_rect(surface, r, th.card);
    }
    let point = |a: i32, b: i32| {
        if side.across() {
            (a as f32 + 0.5, b as f32 + 0.5)
        } else {
            (b as f32 + 0.5, a as f32 + 0.5)
        }
    };
    let end = base + toward * len;
    for sign in [-1, 1] {
        paint::line(
            surface,
            point(tip + sign * half, base),
            point(tip, end),
            1.0,
            th.line,
            edge_alpha,
        );
    }
}

// ---- the keys of a sample ---------------------------------------------------------

/// The keys a sample is worked with: the parts view takes the real keys
/// for itself, so a sample shows the keys it answers as caps that are
/// pressed like buttons (Tab to them, Enter to press). A real caller sends
/// the same keys from the keyboard.
pub(super) const KEYS_LABEL: &str = "キー";

/// How high a cap is.
pub(super) fn key_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn key_w(th: &ShellThemeV1, key: &str) -> i32 {
    widgets::key_cap_width_in(th, key)
}

/// Where the caps of `keys` stand on the line whose middle is `cy`, from
/// `x` on, after the word that says they are keys. The caps that do not
/// fit before `right` are left out (an empty rectangle).
pub(super) fn key_rects<const N: usize>(
    th: &ShellThemeV1,
    x: i32,
    cy: i32,
    right: i32,
    keys: [&str; N],
) -> [ShellRect; N] {
    let label = paint::measure(KEYS_LABEL, th.text(11, [0; 3]));
    let gap = scaled(th, 5);
    let h = key_h(th);
    let mut at = x + label + scaled(th, 8);
    core::array::from_fn(|i| {
        let w = key_w(th, keys[i]);
        let r = ShellRect {
            x: at,
            y: cy - h / 2,
            w,
            h,
        };
        at += w + gap;
        if r.right() > right {
            ShellRect::EMPTY
        } else {
            r
        }
    })
}

/// How wide the keys of `keys` are with their word.
pub(super) fn keys_width(th: &ShellThemeV1, keys: &[&str]) -> i32 {
    let label = paint::measure(KEYS_LABEL, th.text(11, [0; 3]));
    let gap = scaled(th, 5);
    label + scaled(th, 8) + keys.iter().map(|k| key_w(th, k) + gap).sum::<i32>() - gap
}

/// Draws the word and the caps of `keys` at `rects` (`key_rects`). Cap
/// `i` is control `controls[i]` of the sample, for the pointer's touch, or
/// does nothing now (`None`), and is drawn faint.
pub(super) fn draw_keys(
    surface: &mut Surface<'_>,
    look: &PartLook,
    x: i32,
    cy: i32,
    keys: &[&str],
    rects: &[ShellRect],
    controls: &[Option<u8>],
) {
    let th = surface.th;
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        KEYS_LABEL,
        scaled(&th, 40),
    );
    for ((key, r), control) in keys.iter().zip(rects).zip(controls) {
        if r.is_empty() {
            continue;
        }
        let touch = control.map_or(Touch::Rest, |c| look.touch_of(c));
        let live = control.is_some();
        let (fill, edge, ink) = match (live, touch) {
            (false, _) => (6, 22, th.ink_dim),
            (true, Touch::Rest) => (14, 44, th.ink_soft),
            (true, Touch::Hover) => (14 + Touch::Hover.wash(), 90, th.ink),
            (true, Touch::Pressed) => (14 + Touch::Pressed.wash(), 110, th.ink),
        };
        paint::fill_round_rect(surface, *r, 4, th.line, fill);
        paint::stroke_round_rect(
            surface,
            *r,
            4,
            if touch == Touch::Rest {
                th.line
            } else {
                th.ink_faint
            },
            edge,
        );
        let style = th.text(11, ink);
        let w = paint::measure(key, style);
        let _ = paint::text(
            surface,
            r.x + (r.w - w) / 2,
            th.text_top(r.y + r.h / 2 + i32::from(touch == Touch::Pressed), 11),
            style,
            key,
            w + 1,
        );
    }
}

/// How tall the line of keys under a sample is. A state's cell has no keys
/// to press: it leaves the line out, and draws the part as if it were
/// there, so that it stands as in the sample (`with_keys`).
pub(super) fn keys_room(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// The rectangle a part lays itself out in: `r` for the sample to try,
/// `r` with room for the line of keys under it for a state's cell (which
/// cuts the line off: it lies outside the cell).
pub(super) fn with_keys(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    if look.trying {
        r
    } else {
        ShellRect {
            h: r.h + keys_room(th),
            ..r
        }
    }
}

/// The press beside an open surface: the whole sample, which a sample
/// lists last, so that every other control comes first.
pub(super) const fn outside(r: ShellRect) -> ShellRect {
    r
}

// ---- small things the samples share ------------------------------------------------

/// A small button saying `label` in `r` at `level`: `lit` is how far the
/// pointer's touch has come, `pressed` while it is held; dim when it
/// cannot be pressed (`enabled` false).
pub(super) fn small_button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    label: &str,
    level: ButtonLevel,
    lit: f32,
    pressed: bool,
    enabled: bool,
) {
    let th = surface.th;
    if !enabled {
        paint::stroke_round_rect(
            surface,
            r,
            widgets::BUTTON_RADIUS,
            th.line,
            th.line_alpha.max(40) / 2,
        );
        let style = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
        let w = paint::measure(label, style);
        let _ = paint::text(
            surface,
            r.x + (r.w - w) / 2,
            th.text_top(r.y + r.h / 2, widgets::BUTTON_TEXT_PX),
            style,
            label,
            w + 1,
        );
        return;
    }
    widgets::button(surface, r, label, level, lit, pressed);
}

/// How lit and whether pressed control `control` is by the pointer in
/// `look`.
pub(super) fn touched(look: &PartLook, control: u8) -> (f32, bool) {
    let touch = look.touch_of(control);
    (
        widgets::touch_amount(touch, None, false),
        touch == Touch::Pressed,
    )
}

/// How long the digits of a number of `cols` columns take to roll.
pub(super) fn ticker_ms(cols: usize) -> u64 {
    super::motion::ticker::total_ms(cols, TICKER_MS, super::super::motion::STAGGER_MS)
}

/// The line under a sample that says what came of it: a mark drawn stroke
/// by stroke when there is one, and the words, which come up into place
/// over `MOVE_MS` from `old` when they changed `since_ms` ago.
pub(super) fn result_line(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    words: (&str, Rgb),
    old: Option<&str>,
    mark: Option<(kit::Mark, f32)>,
    since_ms: u64,
    ground: Rgb,
) {
    let th = surface.th;
    let mut x = x;
    if let Some((which, drawn)) = mark {
        let size = scaled(&th, 12) as f32;
        let color = match which {
            kit::Mark::Check => th.ok,
            kit::Mark::Cross => th.attention,
        };
        kit::mark(
            surface,
            x as f32,
            cy as f32 - size / 2.0,
            size,
            which,
            drawn,
            color,
        );
        x += scaled(&th, 17);
    }
    let style = th.text(12, words.1);
    let t = if since_ms == REST {
        1.0
    } else {
        super::super::motion::ease_out(super::motion::progress(since_ms, MOVE_MS))
    };
    let travel = super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0;
    let clip = ShellRect {
        x,
        w: clip.right() - x,
        ..clip
    };
    let old_style = th.text(12, th.ink_soft);
    kit::text_swap(
        surface,
        clip,
        x,
        th.text_top(cy, 12),
        old.filter(|o| *o != words.0).map(|o| (o, old_style)),
        (words.0, style),
        t,
        travel,
        ground,
    );
}

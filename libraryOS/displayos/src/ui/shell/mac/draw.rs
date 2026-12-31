//! Draws the seats in the top bar and the sheet of the connections. The
//! copy is about somewhere else, so it is never the brightest thing on the
//! screen: the desktop's own colors, shape and word before color. What
//! moves by itself follows the motion clock (`ShellSnapshotV1::anim_ms`):
//! with motion off every part shows its final look.
//!
//! The mark of a person is three by three points: squares of whole pixels
//! on a grid of whole pixels, laid out by who the owner says the person
//! is. No company's logo or shape is drawn.

use libos_common::host_view::{HostViewProviderV1, HostViewRowV1};

use super::super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::super::motion;
use super::super::paint::{self, Rgb, Surface};
use super::super::panels::{self, Motion};
use super::super::snapshot::ShellSnapshotV1;
use super::super::theme::ShellThemeV1;
use super::super::widgets::{self, Touch};
use super::words::{self, Mark, Rung, Seat, SeatState, Seats};
use super::{DRAIN_MS, FILL_MS, MacText, PULSE_MS, ShellMacLaneV1, ShellMacV1, TWINKLE_MS};
use crate::ui::text::vector::VectorTextStyle;

/// The seats' place in the top bar: wide on a wide display, the usual one,
/// and room for one badge on a small display.
const LAMP_W: i32 = 168;
const LAMP_WIDE_W: i32 = 264;
const LAMP_SMALL_W: i32 = 48;
const LAMP_H: i32 = 24;
/// Between the seats' place and the state's.
const LAMP_GAP: i32 = 8;
/// From this width the place is wide; below the narrower one it is small.
const LAMP_WIDE_AT: i32 = 1600;
const LAMP_WORDS_AT: i32 = 900;
/// Between two badges.
const BADGE_GAP: i32 = 6;

/// The seats' place in the top bar, left of the state. Empty in a desktop
/// without the lane, and there the tabs keep the room.
pub(in super::super) fn lamp_rect(layout: &ShellLayoutV1) -> ShellRect {
    let state = panels::region_rect(layout, panels::REGION_STATE);
    if !layout.mac {
        return ShellRect {
            x: state.x,
            ..ShellRect::EMPTY
        };
    }
    let w = if layout.w >= LAMP_WIDE_AT {
        LAMP_WIDE_W
    } else if layout.w >= LAMP_WORDS_AT {
        LAMP_W
    } else {
        LAMP_SMALL_W
    };
    ShellRect {
        x: state.x - LAMP_GAP - w,
        y: 4,
        w,
        h: TOP_H - 8,
    }
}

fn mark_color(th: &ShellThemeV1, live: Rgb, mark: Mark, attention: bool, faint: bool) -> Rgb {
    match mark {
        _ if faint => th.ink_faint,
        _ if attention => th.attention,
        Mark::Ring | Mark::RingDot => live,
        Mark::Outline => th.ink_faint,
        _ => th.ink_soft,
    }
}

/// A sign of 14 x 14 pixels around (`cx`, `cy`).
pub(in super::super) fn draw_mark(
    surface: &mut Surface<'_>,
    mark: Mark,
    cx: i32,
    cy: i32,
    color: Rgb,
) {
    let (fx, fy) = (cx as f32, cy as f32);
    let square = |size: i32| ShellRect {
        x: cx - size / 2,
        y: cy - size / 2,
        w: size,
        h: size,
    };
    match mark {
        Mark::Dot => paint::fill_circle(surface, fx, fy, 3.0, color, 255),
        Mark::Dots => {
            for dx in [-4.5, 0.0, 4.5] {
                paint::fill_circle(surface, fx + dx, fy, 1.7, color, 255);
            }
        }
        Mark::Ring => paint::ring(surface, fx, fy, 5.0, 1.8, color, 255),
        Mark::RingDot => {
            paint::ring(surface, fx, fy, 5.2, 1.5, color, 255);
            paint::fill_circle(surface, fx, fy, 2.0, color, 255);
        }
        Mark::Bar => {
            let bar = ShellRect {
                x: cx - 1,
                y: cy - 6,
                w: 2,
                h: 8,
            };
            paint::fill_round_rect(surface, bar, 1, color, 255);
            paint::fill_circle(surface, fx, fy + 5.0, 1.4, color, 255);
        }
        Mark::StopRequested => {
            let frame = square(10);
            paint::stroke_round_rect(surface, frame, 2, color, 255);
            let half = ShellRect {
                x: frame.x + 2,
                y: cy,
                w: frame.w - 4,
                h: frame.h / 2 - 2,
            };
            paint::fill_rect(surface, half, color);
        }
        Mark::StopConfirmed => paint::fill_round_rect(surface, square(10), 2, color, 255),
        Mark::Broken => {
            // A ring of twelve chords with three of them missing.
            let at = |step: u32| {
                let angle = step as f32 * core::f32::consts::TAU / 12.0;
                (fx + 5.2 * libm::cosf(angle), fy + 5.2 * libm::sinf(angle))
            };
            for step in (0..12).filter(|step| step % 4 != 0) {
                paint::line(surface, at(step), at(step + 1), 1.8, color, 255);
            }
        }
        Mark::Outline => paint::ring(surface, fx, fy, 4.6, 1.2, color, 255),
    }
}

/// Which of the nine points of a mark are lit, row by row from the top
/// left, by who the owner says the person is. The empty seat lights none.
pub fn shell_mac_mark_pattern(provider: Option<HostViewProviderV1>) -> [bool; 9] {
    let lit = |points: &[usize]| core::array::from_fn(|at| points.contains(&at));
    match provider {
        // The corners and the middle: both diagonals.
        Some(HostViewProviderV1::OpenaiDots) => lit(&[0, 2, 4, 6, 8]),
        // The four arms of a cross, without its middle.
        Some(HostViewProviderV1::MetaMuse) => lit(&[1, 3, 5, 7]),
        // The middle row.
        Some(HostViewProviderV1::LocalTest) => lit(&[3, 4, 5]),
        // The middle alone.
        Some(HostViewProviderV1::Other) => lit(&[4]),
        None => [false; 9],
    }
}

/// The nine points of a mark whose tile starts at (`x`, `y`): squares of
/// 2 pixels four apart in the small tile (18 pixels), of 3 pixels eight
/// apart in the large one (30 pixels). Whole pixels only.
pub fn shell_mac_mark_points(x: i32, y: i32, large: bool) -> [ShellRect; 9] {
    let (tile, side, pitch) = if large { (30, 3, 8) } else { (18, 2, 4) };
    let span = side + pitch * 2;
    let (ox, oy) = (x + (tile - span) / 2, y + (tile - span) / 2);
    core::array::from_fn(|at| ShellRect {
        x: ox + (at % 3) as i32 * pitch,
        y: oy + (at / 3) as i32 * pitch,
        w: side,
        h: side,
    })
}

/// The color of a mark's lit points.
fn mark_ink(
    th: &ShellThemeV1,
    accent: Rgb,
    provider: Option<HostViewProviderV1>,
    faint: bool,
) -> Rgb {
    match provider {
        _ if faint => th.ink_faint,
        Some(HostViewProviderV1::OpenaiDots) => th.brand,
        Some(HostViewProviderV1::MetaMuse) => accent,
        _ => th.ink_soft,
    }
}

/// A person's mark: its tile and nine points, one of them lit up while
/// `twinkle` says so.
fn draw_person_mark(
    surface: &mut Surface<'_>,
    (x, y, large): (i32, i32, bool),
    provider: Option<HostViewProviderV1>,
    lit: Rgb,
    twinkle: Option<u8>,
    strength: f32,
) {
    let th = surface.th;
    let tile = if large { 30 } else { 18 };
    let alpha = |full: f32| (full * strength) as u8;
    paint::fill_round_rect(
        surface,
        ShellRect {
            x,
            y,
            w: tile,
            h: tile,
        },
        if large { 8 } else { 5 },
        th.line,
        alpha(40.0),
    );
    let pattern = shell_mac_mark_pattern(provider);
    for (at, point) in shell_mac_mark_points(x, y, large).into_iter().enumerate() {
        if twinkle == Some(at as u8) {
            paint::blend_rect(surface, point, th.ink, alpha(255.0));
        } else if pattern[at] {
            paint::blend_rect(surface, point, lit, alpha(255.0));
        } else {
            paint::blend_rect(surface, point, th.ink_dim, alpha(110.0));
        }
    }
}

/// How a person stands, beside the name: a filled sign, a ring, a point.
fn draw_state(
    surface: &mut Surface<'_>,
    (cx, cy): (i32, i32),
    seat: &Seat,
    faint: bool,
    strength: f32,
) {
    let th = surface.th;
    let alpha = (255.0 * strength) as u8;
    let color = if faint {
        th.ink_faint
    } else if seat.attention {
        th.attention
    } else {
        match seat.state {
            SeatState::Moving => th.ok,
            SeatState::Waiting => th.attention,
            SeatState::Away => th.ink_faint,
        }
    };
    match seat.state {
        SeatState::Moving if !faint => {
            paint::fill_circle(surface, cx as f32, cy as f32, 3.0, color, alpha)
        }
        SeatState::Waiting if !faint => {
            paint::ring(surface, cx as f32, cy as f32, 3.0, 1.2, color, alpha)
        }
        _ => paint::blend_rect(
            surface,
            ShellRect {
                x: cx - 1,
                y: cy - 1,
                w: 2,
                h: 2,
            },
            color,
            alpha,
        ),
    }
}

// ---- the seats in the top bar ----------------------------------------------------

/// How the seats share their place: each with its name, each by its mark,
/// or all of them in one badge with their number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSeatFormV1 {
    Named,
    Marks,
    Together,
}

fn seat_w(form: ShellSeatFormV1, seat: Option<&Seat>, empty: &str, style: VectorTextStyle) -> i32 {
    match (form, seat) {
        (ShellSeatFormV1::Named, Some(seat)) => {
            3 + 18 + 6 + paint::measure(seat.name.as_str(), style) + 6 + 6 + 8
        }
        (ShellSeatFormV1::Named, None) => 3 + 18 + 6 + paint::measure(empty, style) + 10,
        (_, Some(_)) => 3 + 18 + 4 + 6 + 7,
        (_, None) => 3 + 18 + 3,
    }
}

fn ask_w(ask: &str, style: VectorTextStyle) -> i32 {
    10 + paint::measure(ask, style) + 10
}

/// The words of the one badge: what waits, when there is room for it, else
/// how many take part (none when nobody does).
fn together_text(seats: &Seats, w: i32, style: VectorTextStyle) -> MacText<32> {
    let count = match seats.count() {
        0 => MacText::EMPTY,
        n => MacText::of(format_args!("{n}")),
    };
    match seats.ask {
        Some(ask) if together_w(ask.as_str(), style) <= w => ask,
        _ => count,
    }
}

fn together_w(text: &str, style: VectorTextStyle) -> i32 {
    if text.is_empty() {
        3 + 18 + 3
    } else {
        3 + 18 + 6 + paint::measure(text, style) + 10
    }
}

/// The badges of a form, left to right, as wide as each is.
fn badge_widths(
    seats: &Seats,
    (form, room): (ShellSeatFormV1, i32),
    style: VectorTextStyle,
) -> ([i32; 4], i32) {
    let mut out = [0; 4];
    if form == ShellSeatFormV1::Together {
        out[0] = together_w(together_text(seats, room, style).as_str(), style);
        return (out, out[0]);
    }
    let empty = seats.empty.unwrap_or("");
    if seats.count() == 0 {
        out[0] = seat_w(form, None, empty, style);
    }
    for (at, seat) in seats.seats.iter().enumerate() {
        if let Some(seat) = seat {
            out[at] = seat_w(form, Some(seat), empty, style);
        }
    }
    if let Some(ask) = seats.ask {
        out[3] = ask_w(ask.as_str(), style);
    }
    let shown = out.iter().filter(|w| **w > 0).count() as i32;
    (
        out,
        out.iter().sum::<i32>() + BADGE_GAP * (shown - 1).max(0),
    )
}

/// The form the seats take in a place `w` pixels wide.
fn form_in(seats: &Seats, w: i32, style: VectorTextStyle) -> ShellSeatFormV1 {
    [ShellSeatFormV1::Named, ShellSeatFormV1::Marks]
        .into_iter()
        .find(|form| badge_widths(seats, (*form, w), style).1 <= w)
        .unwrap_or(ShellSeatFormV1::Together)
}

/// The form the seats take in the top bar of `layout`; `None` while there
/// are none.
pub fn shell_mac_seat_form(layout: &ShellLayoutV1, mac: &ShellMacV1) -> Option<ShellSeatFormV1> {
    let seats = words::shell_mac_seats(mac)?;
    let layout = &layout.in_units();
    let r = lamp_rect(layout);
    Some(form_in(
        &seats,
        r.w,
        layout.theme.text(12, layout.theme.ink),
    ))
}

/// The seats in the top bar; nothing while there are none.
pub(in super::super) fn draw_lamp(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    r: ShellRect,
    snap: &ShellSnapshotV1,
    motion: Motion<'_>,
) {
    let (now, touch) = super::lamp_state(snap);
    let before = motion
        .raw()
        .map(|(prev, t)| (words::shell_mac_seats(&prev.mac), t))
        .filter(|(was, _)| was.map(settled) != now.map(settled));
    // A changed value settles once: the old one leaves, the new one comes.
    // A point that lights up and what waits coming up have their own
    // timing, and are drawn on the new value at once.
    let (shown, strength) = match before {
        Some((was, t)) if t < 0.5 => (was, 1.0 - t * 2.0),
        Some((_, t)) => (now, t * 2.0 - 1.0),
        None => (now, 1.0),
    };
    if let Some(seats) = shown {
        draw_seats(surface, layout, r, &seats, (touch, strength, snap.anim_ms));
    }
}

/// The seats without what moves by its own timing.
fn settled(seats: Seats) -> Seats {
    let mut out = seats;
    out.ask = None;
    out.asked_ms = 0;
    for seat in out.seats.iter_mut().flatten() {
        seat.contact_ms = 0;
    }
    out
}

/// How far a part that began at `at_ms` has come at `now_ms` in `length`:
/// over when motion is off (`now_ms` 0) or when it was not seen beginning.
fn come(now_ms: u64, at_ms: u64, length: u64) -> f32 {
    if now_ms == 0 || at_ms == 0 || now_ms < at_ms {
        return 1.0;
    }
    motion::progress(now_ms - at_ms, length)
}

fn draw_seats(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    r: ShellRect,
    seats: &Seats,
    (touch, strength, now_ms): (Touch, f32, u64),
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    let ink = if seats.faint {
        th.ink_faint
    } else {
        th.ink_soft
    };
    let style = th.text(12, paint::mix(th.bar, ink, strength));
    let form = form_in(seats, r.w, style);
    let (widths, total) = badge_widths(seats, (form, r.w), style);
    let alpha = |full: u8| (f32::from(full) * strength) as u8;
    let mut x = r.right() - total;
    let shell = |surface: &mut Surface<'_>, badge: ShellRect, edge: Rgb, edge_alpha: u8| {
        paint::fill_round_rect(surface, badge, LAMP_H / 2, th.line, alpha(8) + touch.wash());
        paint::stroke_round_rect(surface, badge, LAMP_H / 2, edge, edge_alpha);
    };
    let badge = |x: i32, w: i32| ShellRect {
        x,
        y: cy - LAMP_H / 2,
        w,
        h: LAMP_H,
    };
    let twinkle = |seat: &Seat| {
        (now_ms != 0
            && seat.contact_ms != 0
            && now_ms >= seat.contact_ms
            && now_ms - seat.contact_ms < TWINKLE_MS)
            .then_some(seat.twinkle)
    };
    if form == ShellSeatFormV1::Together {
        let b = badge(x, widths[0]);
        let asks = seats.ask.is_some();
        shell(
            surface,
            b,
            if asks { th.attention } else { th.line },
            alpha(if asks { 160 } else { 46 }),
        );
        let first = seats.seats.iter().flatten().next();
        let provider = first.map(|seat| seat.provider);
        draw_person_mark(
            surface,
            (b.x + 3, cy - 9, false),
            provider,
            mark_ink(&th, layout.accent, provider, seats.faint),
            first.and_then(twinkle),
            strength,
        );
        let text = together_text(seats, r.w, style);
        let color = if asks && !seats.faint {
            th.attention
        } else {
            ink
        };
        let _ = paint::text(
            surface,
            b.x + 3 + 18 + 6,
            th.text_top(cy, 12),
            th.text(12, paint::mix(th.bar, color, strength)),
            text.as_str(),
            b.w,
        );
        return;
    }
    if seats.count() == 0 {
        let b = badge(x, widths[0]);
        shell(surface, b, th.line, alpha(46));
        draw_person_mark(
            surface,
            (b.x + 3, cy - 9, false),
            None,
            th.ink_faint,
            None,
            strength,
        );
        if form == ShellSeatFormV1::Named {
            let _ = paint::text(
                surface,
                b.x + 3 + 18 + 6,
                th.text_top(cy, 12),
                style,
                seats.empty.unwrap_or(""),
                b.w,
            );
        }
        x += widths[0] + BADGE_GAP;
    }
    for (at, seat) in seats.seats.iter().enumerate() {
        let Some(seat) = seat else {
            continue;
        };
        let b = badge(x, widths[at]);
        let edge = if seat.attention && !seats.faint {
            th.attention
        } else {
            th.line
        };
        shell(
            surface,
            b,
            edge,
            alpha(if edge == th.line { 46 } else { 120 }),
        );
        draw_person_mark(
            surface,
            (b.x + 3, cy - 9, false),
            Some(seat.provider),
            mark_ink(&th, layout.accent, Some(seat.provider), seats.faint),
            twinkle(seat),
            strength,
        );
        let state_x = if form == ShellSeatFormV1::Named {
            let name_w = paint::text(
                surface,
                b.x + 3 + 18 + 6,
                th.text_top(cy, 12),
                style,
                seat.name.as_str(),
                b.w,
            );
            b.x + 3 + 18 + 6 + name_w + 6 + 3
        } else {
            b.x + 3 + 18 + 4 + 3
        };
        draw_state(surface, (state_x, cy), seat, seats.faint, strength);
        x += widths[at] + BADGE_GAP;
    }
    if let Some(ask) = seats.ask {
        // It comes up on a spring, from its middle.
        let grow = motion::ease_spring(come(now_ms, seats.asked_ms, motion::SHOW_MS));
        let full = badge(x, widths[3]);
        let (w, h) = (
            libm::roundf((full.w as f32) * grow) as i32,
            libm::roundf((full.h as f32) * grow) as i32,
        );
        if w > 0 && h > 0 {
            let b = ShellRect {
                x: full.x + (full.w - w) / 2,
                y: full.y + (full.h - h) / 2,
                w,
                h,
            };
            paint::stroke_round_rect(surface, b, h / 2, th.attention, alpha(200));
        }
        if grow >= 0.6 {
            let shown = (grow.min(1.0) - 0.6) / 0.4;
            let _ = paint::text(
                surface,
                full.x + 10,
                th.text_top(cy, 12),
                th.text(12, paint::mix(th.bar, th.attention, strength * shown)),
                ask.as_str(),
                full.w,
            );
        }
    }
}

/// `text` as far as it fits into `max_w`, ended with `…` at a character
/// boundary when it does not.
pub(in super::super) fn fit(text: &str, style: VectorTextStyle, max_w: i32) -> MacText<192> {
    let whole = MacText::of(format_args!("{text}"));
    if whole.as_str().len() == text.len() && paint::measure(text, style) <= max_w {
        return whole;
    }
    #[cfg(test)]
    paint::note_short(text);
    let mut cut = MacText::EMPTY;
    for (at, ch) in text.char_indices() {
        let next = MacText::of(format_args!("{}…", &text[..at + ch.len_utf8()]));
        if !next.as_str().ends_with('…') || paint::measure(next.as_str(), style) > max_w {
            break;
        }
        cut = next;
    }
    cut
}

// ---- the sheet ------------------------------------------------------------------

const SHEET_W: i32 = 720;
const SHEET_TOP: i32 = 28;
const HEAD_H: i32 = 56;
/// The band of the entrance and the freshness of the copy.
const BAND_H: i32 = 36;
const FOOT_H: i32 = 52;
const CARD_H: i32 = 168;
const SEATS_H: i32 = 156;
const ASK_H: i32 = 112;
const NOTES_H: i32 = 104;
const EMPTY_H: i32 = 72;
const GAP: i32 = 8;
const PAD: i32 = 16;
/// How far the sheet's shadow reaches below it.
const SHADOW_H: i32 = 24;
/// The freshness line: as wide as this, two pixels high.
const WIRE_W: i32 = 44;
/// A step of a connection: a square this wide.
const RUNG: i32 = 6;

/// What the body of the sheet lists: the permits (or the open seats, or
/// the sentence of their absence), what waits for the owner, then what is
/// good to know.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Empty,
    Seats,
    Permit(usize),
    Ask,
    Notes,
}

impl Item {
    const fn height(self) -> i32 {
        match self {
            Self::Empty => EMPTY_H,
            Self::Seats => SEATS_H,
            Self::Permit(_) => CARD_H,
            Self::Ask => ASK_H,
            Self::Notes => NOTES_H,
        }
    }
}

fn items(mac: &ShellMacV1) -> ([Item; 6], usize) {
    let mut out = [Item::Notes; 6];
    // Without a copy there is nothing to know about it.
    match mac.lane {
        ShellMacLaneV1::Off => {
            out[0] = Item::Seats;
            return (out, 1);
        }
        ShellMacLaneV1::Busy => {
            out[0] = Item::Empty;
            return (out, 1);
        }
        _ => {}
    }
    let (_, permits) = words::sheet_state(mac);
    let count = if permits { mac.facts.rows().len() } else { 0 };
    let mut n = 0;
    for at in 0..count {
        out[n] = Item::Permit(at);
        n += 1;
    }
    if count == 0 {
        out[n] = if words::open_seats(mac) {
            Item::Seats
        } else {
            Item::Empty
        };
        n += 1;
    }
    if words::ask_lines(mac).is_some() {
        out[n] = Item::Ask;
        n += 1;
    }
    out[n] = Item::Notes;
    (out, n + 1)
}

/// The room for the body: at most three permits, one on a small display.
fn body_room(layout: &ShellLayoutV1) -> i32 {
    let wide = if layout.is_compact() {
        CARD_H
    } else {
        CARD_H * 3 + GAP * 3
    };
    // Below the sheet stays room for its shadow.
    wide.min(layout.main.h - SHEET_TOP - SHADOW_H - HEAD_H - BAND_H - FOOT_H)
}

/// The items from `first` that fit, and their height together.
fn visible(layout: &ShellLayoutV1, mac: &ShellMacV1, first: usize) -> (usize, i32) {
    let (list, count) = items(mac);
    let room = body_room(layout);
    let (mut n, mut h) = (0, 0);
    for item in &list[first.min(count)..count] {
        let next = h + item.height() + if n > 0 { GAP } else { 0 };
        if n > 0 && next + GAP > room {
            break;
        }
        (n, h) = (n + 1, next);
    }
    (n, h + GAP)
}

/// The first item the sheet can start with and still show the last.
pub(in super::super) fn sheet_last_first(layout: &ShellLayoutV1, mac: &ShellMacV1) -> usize {
    let (_, count) = items(mac);
    (0..count)
        .find(|first| first + visible(layout, mac, *first).0 >= count)
        .unwrap_or(0)
}

/// The sheet as it stands for what it shows. `None` gives the place of the
/// largest one, which every other lies inside of.
pub(in super::super) fn sheet_rect(
    layout: &ShellLayoutV1,
    shown: Option<(&ShellMacV1, usize)>,
) -> ShellRect {
    let compact = layout.is_compact();
    let w = if compact {
        layout.main.w
    } else {
        SHEET_W.min(layout.main.w - 48)
    }
    .max(0);
    let body = match shown {
        Some((mac, first)) if !compact => visible(layout, mac, first).1.min(body_room(layout)),
        _ => body_room(layout),
    };
    ShellRect {
        x: layout.main.x + (layout.main.w - w) / 2,
        y: layout.main.y + if compact { 0 } else { SHEET_TOP },
        w,
        h: if compact {
            layout.main.h
        } else {
            HEAD_H + BAND_H + body + FOOT_H
        },
    }
}

/// The inks of a copy that is new, and of one that is not: an old copy
/// loses its colors as well as its strength.
#[derive(Clone, Copy)]
struct Inks {
    strong: Rgb,
    soft: Rgb,
    faint: Rgb,
    old: bool,
    /// The motion clock; 0 draws everything at rest.
    now_ms: u64,
}

/// Draws the sheet over the work area. `first` is the item it starts with.
pub(in super::super) fn draw_sheet(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    first: usize,
) {
    let th = surface.th;
    let mac = &snap.mac;
    let first = first.min(sheet_last_first(layout, mac));
    let sheet = sheet_rect(layout, Some((mac, first)));
    if !super::super::palette::floats(layout) {
        widgets::sheet(surface, sheet);
    }
    let old = matches!(mac.lane, ShellMacLaneV1::Late | ShellMacLaneV1::Lost);
    let inks = if old {
        Inks {
            strong: th.ink_faint,
            soft: th.ink_dim,
            faint: th.ink_dim,
            old,
            now_ms: snap.anim_ms,
        }
    } else {
        Inks {
            strong: th.ink,
            soft: th.ink_soft,
            faint: th.ink_faint,
            old,
            now_ms: snap.anim_ms,
        }
    };
    draw_head(surface, layout, mac, sheet, inks);
    draw_band(surface, mac, sheet, snap.anim_ms);

    let (list, count) = items(mac);
    let (shown, _) = visible(layout, mac, first);
    let mut y = sheet.y + HEAD_H + BAND_H;
    for item in &list[first..(first + shown).min(count)] {
        let r = ShellRect {
            x: sheet.x + PAD,
            y,
            w: sheet.w - PAD * 2,
            h: item.height(),
        };
        match item {
            Item::Empty => draw_empty(surface, mac, r, inks),
            Item::Seats => draw_open_seats(surface, layout, mac, r),
            Item::Permit(at) => draw_permit(surface, layout, mac, at_row(mac, *at), *at, r, inks),
            Item::Ask => draw_ask(surface, mac, r, snap.anim_ms),
            Item::Notes => draw_notes(surface, r),
        }
        y = r.bottom() + GAP;
    }
    draw_foot(surface, mac, sheet, first + shown < count || first > 0);
}

fn at_row(mac: &ShellMacV1, at: usize) -> &HostViewRowV1 {
    &mac.facts.rows()[at]
}

fn rule(surface: &mut Surface<'_>, x: i32, y: i32, w: i32) {
    let th = surface.th;
    let r = ShellRect { x, y, w, h: 1 };
    paint::blend_rect(surface, r, th.line, th.line_alpha.max(24));
}

fn draw_head(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    mac: &ShellMacV1,
    sheet: ShellRect,
    inks: Inks,
) {
    let th = surface.th;
    let (sentence, permits) = words::sheet_state(mac);
    // With permits under it, the sentence stands in the head; without, it
    // is what the body says.
    let sentence = sentence.filter(|_| permits);
    let title_cy = sheet.y + if sentence.is_some() { 20 } else { HEAD_H / 2 };
    let status = words::sheet_status(mac);
    let status_w = paint::text_right(
        surface,
        sheet.right() - PAD - 2,
        th.text_top(title_cy, 12),
        th.text(12, th.ink_soft),
        status.as_str(),
        sheet.w / 2,
    );
    let _ = paint::text(
        surface,
        sheet.x + PAD + 2,
        th.text_top(title_cy, 15),
        th.text(15, th.ink),
        "外部AI（Mac側の写し）",
        sheet.w - PAD * 2 - status_w - 12,
    );
    if let Some(sentence) = sentence {
        let cy = sheet.y + 41;
        let asks = words::shell_mac_sentence(&ShellMacV1 {
            hidden: false,
            session_ends_unix_ms: 0,
            ..*mac
        });
        let (mark, color) = match asks {
            Some((mark, _)) if !inks.old => (mark, th.attention),
            _ if inks.old => (Mark::Outline, th.attention),
            _ => (Mark::Dot, layout.accent),
        };
        draw_mark(surface, mark, sheet.x + PAD + 9, cy, color);
        let style = th.text(12, if inks.old { th.ink_soft } else { color });
        let text = fit(sentence.as_str(), style, sheet.w - PAD * 2 - 28);
        let _ = paint::text(
            surface,
            sheet.x + PAD + 24,
            th.text_top(cy, 12),
            style,
            text.as_str(),
            sheet.w - PAD * 2 - 24,
        );
    }
}

/// The band under the head: how far the entrance reaches, and how new the
/// copy is. The line at the right fills when a frame comes and runs down
/// until the next is due; an old copy stops it short in the color of
/// attention, a lost one leaves it empty.
fn draw_band(surface: &mut Surface<'_>, mac: &ShellMacV1, sheet: ShellRect, now_ms: u64) {
    let th = surface.th;
    let band = ShellRect {
        x: sheet.x,
        y: sheet.y + HEAD_H,
        w: sheet.w,
        h: BAND_H,
    };
    rule(surface, band.x + 1, band.y, band.w - 2);
    rule(surface, band.x + 1, band.bottom() - 1, band.w - 2);
    let cy = band.y + band.h / 2;

    // How new the copy is, at the right.
    let late = matches!(mac.lane, ShellMacLaneV1::Late | ShellMacLaneV1::Lost);
    let fresh_style = th.text(11, if late { th.attention } else { th.ink_soft });
    let fresh = words::freshness(mac);
    let fresh_w = paint::text_right(
        surface,
        band.right() - PAD - 2,
        th.text_top(cy, 11),
        fresh_style,
        fresh.as_str(),
        band.w / 2,
    );
    let wire = ShellRect {
        x: band.right() - PAD - 2 - fresh_w - 8 - WIRE_W,
        y: cy - 1,
        w: WIRE_W,
        h: 2,
    };
    paint::blend_rect(surface, wire, th.line, th.line_alpha.max(60));
    let (full, color) = shell_mac_wire(mac, now_ms);
    let filled = libm::roundf((WIRE_W as f32) * full) as i32;
    if filled > 0 {
        let color = if color { th.attention } else { th.ok };
        paint::fill_rect(surface, ShellRect { w: filled, ..wire }, color);
    }

    // The entrance, at the left.
    let mut x = band.x + PAD + 2;
    x += paint::text(
        surface,
        x,
        th.text_top(cy, 12),
        th.text(12, th.ink_soft),
        "入口",
        60,
    ) + 10;
    let (on, note) = words::entrance(mac);
    let seg_style = |lit: bool| th.text(11, if lit { th.ink } else { th.ink_faint });
    let widths = words::ENTRANCES.map(|word| paint::measure(word, seg_style(false)) + 18);
    let seg = ShellRect {
        x,
        y: cy - 10,
        w: widths.iter().sum(),
        h: 20,
    };
    let mut at_x = seg.x;
    for (at, word) in words::ENTRANCES.into_iter().enumerate() {
        let part = ShellRect {
            x: at_x,
            w: widths[at],
            ..seg
        };
        let lit = on == Some(at);
        if lit {
            paint::blend_rect(surface, part, th.brand, 40);
        }
        let _ = paint::text(
            surface,
            part.x + 9,
            th.text_top(cy, 11),
            seg_style(lit),
            word,
            part.w,
        );
        at_x += part.w;
    }
    paint::stroke_round_rect(surface, seg, 4, th.line, th.line_alpha.max(70));
    let note_x = seg.right() + 10;
    let room = wire.x - 12 - note_x;
    if room > 24 {
        let style = th.text(11, th.ink_faint);
        let text = fit(note, style, room);
        let _ = paint::text(
            surface,
            note_x,
            th.text_top(cy, 11),
            style,
            text.as_str(),
            room,
        );
    }
}

/// How full the freshness line is at `now_ms` on the motion clock, and
/// whether it is drawn in the color of attention. With motion off a new
/// copy keeps it full: there is no shape on the way.
pub fn shell_mac_wire(mac: &ShellMacV1, now_ms: u64) -> (f32, bool) {
    match mac.lane {
        ShellMacLaneV1::Live => {
            if now_ms == 0 || mac.frame_ms == 0 || now_ms < mac.frame_ms {
                return (1.0, false);
            }
            let gone = (now_ms - mac.frame_ms) as f32 / DRAIN_MS as f32;
            ((1.0 - gone).clamp(0.0, 1.0), false)
        }
        ShellMacLaneV1::Late => (0.12, true),
        _ => (0.0, false),
    }
}

fn draw_empty(surface: &mut Surface<'_>, mac: &ShellMacV1, r: ShellRect, inks: Inks) {
    let th = surface.th;
    let (sentence, _) = words::sheet_state(mac);
    let Some(sentence) = sentence else {
        return;
    };
    let style = th.text(13, if inks.old { th.ink_soft } else { th.ink });
    // Two lines at most, broken after a full stop or a comma.
    let text = sentence.as_str();
    let lines = match text
        .match_indices(['。', '、'])
        .map(|(at, mark)| at + mark.len())
        .filter(|at| *at < text.len() && paint::measure(&text[..*at], style) <= r.w - 8)
        .last()
    {
        Some(at) if paint::measure(text, style) > r.w - 8 => [&text[..at], &text[at..]],
        _ => [text, ""],
    };
    let step = 22;
    let top = r.y + r.h / 2 - if lines[1].is_empty() { 0 } else { step / 2 };
    for (at, line) in lines
        .into_iter()
        .filter(|line| !line.is_empty())
        .enumerate()
    {
        let text = fit(line, style, r.w - 8);
        let _ = paint::text(
            surface,
            r.x + 2,
            th.text_top(top + at as i32 * step, 13),
            style,
            text.as_str(),
            r.w,
        );
    }
}

/// The seats of nobody: the two the owner can welcome, with their empty
/// steps, under the sentence of why they are empty.
fn draw_open_seats(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    mac: &ShellMacV1,
    r: ShellRect,
) {
    let th = surface.th;
    let head = ShellRect { h: 44, ..r };
    let inks = Inks {
        strong: th.ink,
        soft: th.ink_soft,
        faint: th.ink_faint,
        old: false,
        now_ms: 0,
    };
    draw_empty(surface, mac, head, inks);
    let w = (r.w - GAP) / 2;
    for (at, (name, about, provider)) in words::OPEN_SEATS.into_iter().enumerate() {
        let card = ShellRect {
            x: r.x + at as i32 * (w + GAP),
            y: r.y + 52,
            w,
            h: r.h - 52,
        };
        paint::fill_round_rect(surface, card, th.radius().max(6), th.line, 7);
        widgets::outline(surface, card, th.radius().max(6));
        let x = card.x + 14;
        draw_person_mark(
            surface,
            (x, card.y + 12, true),
            Some(provider),
            mark_ink(&th, layout.accent, Some(provider), true),
            None,
            1.0,
        );
        let text_x = x + 30 + 12;
        let room = card.right() - 14 - text_x;
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(card.y + 20, 14),
            th.text(14, th.ink_soft),
            name,
            room,
        );
        let style = th.text(11, th.ink_faint);
        let about = fit(about, style, room);
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(card.y + 38, 11),
            style,
            about.as_str(),
            room,
        );
        draw_ladder(
            surface,
            (x, card.right() - 14, card.y + 58),
            [Rung::NotYet; 5],
            (None, 0),
            inks,
        );
    }
}

/// The five steps of a connection, equally spaced: a square each, a line
/// to the next. A step done is filled in the color of order and its line is
/// full; the step waited for is in the warm color and beats; a step that
/// cannot come is an outline; the rest are faint. `fill` is the step whose
/// line fills now, and since when.
fn draw_ladder(
    surface: &mut Surface<'_>,
    (x, right, top): (i32, i32, i32),
    rungs: [Rung; 5],
    fill: (Option<usize>, u64),
    inks: Inks,
) {
    let th = surface.th;
    let step = (right - x) / 5;
    for (at, (name, rung)) in words::RUNGS.into_iter().zip(rungs).enumerate() {
        let left = x + at as i32 * step;
        let square = ShellRect {
            x: left,
            y: top,
            w: RUNG,
            h: RUNG,
        };
        if at + 1 < rungs.len() {
            let bar = ShellRect {
                x: left + RUNG,
                y: top + RUNG / 2,
                w: step - RUNG,
                h: 1,
            };
            paint::blend_rect(surface, bar, th.line, th.line_alpha.max(60));
            if rung == Rung::Done {
                let full = match fill {
                    (Some(filling), at_ms) if filling == at => {
                        motion::ease_out(come(inks.now_ms, at_ms, FILL_MS))
                    }
                    _ => 1.0,
                };
                let w = libm::roundf((bar.w as f32) * full) as i32;
                if w > 0 {
                    let color = if inks.old { inks.faint } else { th.ok };
                    paint::fill_rect(surface, ShellRect { w, ..bar }, color);
                }
            }
        }
        let label_ink = match rung {
            Rung::Done => inks.soft,
            Rung::Now => inks.strong,
            Rung::Stopped if !inks.old => th.attention,
            _ => inks.faint,
        };
        match rung {
            Rung::Done => {
                let color = if inks.old { inks.faint } else { th.ok };
                paint::fill_rect(surface, square, color);
            }
            Rung::Now => {
                let color = if inks.old { inks.faint } else { th.brand };
                paint::fill_rect(surface, square, color);
                // A square ring goes out from it and fades, once every
                // 1.6 seconds.
                if inks.now_ms != 0 && !inks.old {
                    let p = (inks.now_ms % PULSE_MS) as f32 / PULSE_MS as f32;
                    let grow = libm::roundf(7.0 * motion::ease_out(p)) as i32;
                    let alpha = (160.0 * (1.0 - p)) as u8;
                    if grow > 0 && alpha > 0 {
                        let ring = ShellRect {
                            x: square.x - grow,
                            y: square.y - grow,
                            w: RUNG + grow * 2,
                            h: RUNG + grow * 2,
                        };
                        paint::stroke_round_rect(surface, ring, 0, th.brand, alpha);
                    }
                }
            }
            Rung::Stopped => {
                let color = if inks.old { inks.faint } else { th.attention };
                paint::stroke_round_rect(surface, square, 0, color, 255);
            }
            Rung::NotYet => paint::blend_rect(surface, square, th.ink_dim, 120),
        }
        let style = th.text(11, label_ink);
        let label = fit(name, style, step - 4);
        let _ = paint::text(
            surface,
            left,
            th.text_top(top + RUNG + 14, 11),
            style,
            label.as_str(),
            step - 2,
        );
    }
}

fn draw_permit(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    mac: &ShellMacV1,
    row: &HostViewRowV1,
    at: usize,
    r: ShellRect,
    inks: Inks,
) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, th.radius().max(6), th.line, 7);
    widgets::outline(surface, r, th.radius().max(6));
    let x = r.x + 14;
    let right = r.right() - 14;
    let contact = mac.contact_ms[at];
    let twinkle = (inks.now_ms != 0
        && contact != 0
        && inks.now_ms >= contact
        && inks.now_ms - contact < TWINKLE_MS)
        .then_some((row.sequence % 9) as u8);
    draw_person_mark(
        surface,
        (x, r.y + 14, true),
        Some(row.provider),
        mark_ink(&th, layout.accent, Some(row.provider), inks.old),
        twinkle,
        1.0,
    );

    // Who, whether the pen is theirs, and how it stands.
    let cy = r.y + 22;
    let text_x = x + 30 + 12;
    let (mark, word, attention) = words::row_state(row, mac.lane);
    let color = mark_color(&th, layout.accent, mark, attention, inks.old);
    let word_style = th.text(
        12,
        if inks.old {
            inks.strong
        } else if attention {
            th.attention
        } else {
            th.ink_soft
        },
    );
    let word_w = paint::text_right(surface, right, th.text_top(cy, 12), word_style, word, 180);
    draw_mark(surface, mark, right - word_w - 14, cy, color);
    let pen = words::pen_word(row);
    let pen_style = th.text(11, if row.pen { inks.strong } else { inks.faint });
    let pen_w = paint::measure(pen, pen_style) + 16;
    let name_style = th.text(14, inks.strong);
    let name_room = right - word_w - 34 - text_x - pen_w - 10;
    let name = fit(row.name.as_str(), name_style, name_room);
    let name_w = paint::text(
        surface,
        text_x,
        th.text_top(cy, 14),
        name_style,
        name.as_str(),
        name_room,
    );
    let pill = ShellRect {
        x: text_x + name_w + 10,
        y: cy - 9,
        w: pen_w,
        h: 18,
    };
    paint::stroke_round_rect(
        surface,
        pill,
        9,
        if row.pen { inks.strong } else { th.line },
        if row.pen { 90 } else { 40 },
    );
    let _ = paint::text(
        surface,
        pill.x + 8,
        th.text_top(cy, 11),
        pen_style,
        pen,
        pen_w,
    );

    // Who the owner says it is, and the tag in characters.
    let cy = r.y + 42;
    let tag = MacText::<48>::of(format_args!("印 {:04X}", row.tag));
    let tag_w = paint::text_right(
        surface,
        right,
        th.text_top(cy, 11),
        th.text(11, inks.faint),
        tag.as_str(),
        90,
    );
    let provider = fit(
        words::provider_line(row.provider),
        th.text(12, inks.soft),
        right - tag_w - 12 - text_x,
    );
    let _ = paint::text(
        surface,
        text_x,
        th.text_top(cy, 12),
        th.text(12, inks.soft),
        provider.as_str(),
        right - text_x,
    );

    // How far the connection came, and why it does not go on.
    let ladder = words::shell_mac_ladder(row, mac);
    let filling = row.rung.checked_sub(1).map(usize::from);
    let ladder_inks = Inks {
        now_ms: if mac.lane == ShellMacLaneV1::Lost {
            0
        } else {
            inks.now_ms
        },
        ..inks
    };
    if !ladder.attached {
        draw_ladder(
            surface,
            (x, right, r.y + 62),
            ladder.rungs,
            (filling, mac.rung_ms[at]),
            ladder_inks,
        );
    }
    let cy = if ladder.attached { r.y + 70 } else { r.y + 108 };
    let (said, style) = match ladder.stop {
        Some(stop) => (
            MacText::<192>::of(format_args!("止まっています: {stop}")),
            th.text(12, if inks.old { inks.soft } else { th.attention }),
        ),
        None => (
            MacText::of(format_args!("{}", ladder.line)),
            th.text(12, inks.soft),
        ),
    };
    let said = fit(said.as_str(), style, right - x);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 12),
        style,
        said.as_str(),
        right - x,
    );

    // The role and the work; the newest record and until when.
    let pairs: [[(&str, MacText<192>); 2]; 2] = [
        [
            (
                "役目",
                MacText::of(format_args!("{}", words::pen_word(row))),
            ),
            ("作業", MacText::of(format_args!("{}", row.intent.as_str()))),
        ],
        [
            ("直近の記録", MacText::of(format_args!("#{}", row.sequence))),
            (
                "期限",
                MacText::of(format_args!(
                    "{}",
                    words::until(row, mac.tz_offset_min).as_str()
                )),
            ),
        ],
    ];
    for (line, pair) in pairs.iter().enumerate() {
        let cy = r.y + 130 + line as i32 * 22;
        let mut at_x = x;
        for (n, (label, value)) in pair.iter().enumerate() {
            let label_w = paint::text(
                surface,
                at_x,
                th.text_top(cy, 11),
                th.text(11, inks.faint),
                label,
                90,
            );
            let value_x = at_x + label_w + 8;
            let room = if n == 0 { 150 } else { right - value_x };
            let style = th.text(12, inks.soft);
            let value = fit(value.as_str(), style, room);
            let _ = paint::text(
                surface,
                value_x,
                th.text_top(cy, 12),
                style,
                value.as_str(),
                room,
            );
            at_x = value_x + 150 + 16;
        }
    }
}

/// The card of what waits for the owner: who waits for what, and where it
/// is decided. It opens downwards when what waits came.
fn draw_ask(surface: &mut Surface<'_>, mac: &ShellMacV1, r: ShellRect, now_ms: u64) {
    let th = surface.th;
    let Some(lines) = words::ask_lines(mac) else {
        return;
    };
    let open = motion::ease_out(come(now_ms, mac.asked_ms, motion::SHOW_MS));
    let h = libm::roundf((r.h as f32) * open) as i32;
    if h <= 0 {
        return;
    }
    let card = ShellRect { h, ..r };
    paint::fill_round_rect(surface, card, th.radius().max(6), th.attention, 10);
    paint::stroke_round_rect(surface, card, th.radius().max(6), th.attention, 150);
    let x = r.x + 14;
    let room = r.w - 28;
    for (at, line) in lines.iter().enumerate() {
        let (cy, px, ink) = match at {
            0 => (r.y + 22, 14, th.ink),
            1 => (r.y + 48, 12, th.ink_soft),
            _ => (r.y + 48 + (at as i32 - 1) * 21, 12, th.ink_faint),
        };
        // Only what the opening card already holds is drawn.
        if cy + 9 > card.bottom() {
            break;
        }
        let indent = if at == 0 { 24 } else { 0 };
        if at == 0 {
            draw_mark(surface, Mark::Bar, x + 9, cy, th.attention);
        }
        let style = th.text(px, ink);
        let text = fit(line.as_str(), style, room - indent);
        let _ = paint::text(
            surface,
            x + indent,
            th.text_top(cy, px),
            style,
            text.as_str(),
            room - indent,
        );
    }
}

fn draw_notes(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    let _ = paint::text(
        surface,
        r.x + 2,
        th.text_top(r.y + 16, 12),
        th.text(12, th.ink_soft),
        "知っておくこと",
        r.w,
    );
    for (at, line) in words::sheet_notes().iter().enumerate() {
        let style = th.text(12, th.ink_faint);
        let text = fit(line, style, r.w - 4);
        let _ = paint::text(
            surface,
            r.x + 2,
            th.text_top(r.y + 40 + at as i32 * 21, 12),
            style,
            text.as_str(),
            r.w,
        );
    }
}

fn draw_foot(surface: &mut Surface<'_>, mac: &ShellMacV1, sheet: ShellRect, moves: bool) {
    let th = surface.th;
    let top = sheet.bottom() - FOOT_H;
    rule(surface, sheet.x + 1, top, sheet.w - 2);
    let more = (mac.facts.residents as usize).saturating_sub(mac.facts.rows().len());
    let keys = if moves {
        "↑↓ 移動   Esc 閉じる"
    } else {
        "Esc 閉じる"
    };
    let right_w = paint::text_right(
        surface,
        sheet.right() - PAD - 2,
        th.text_top(top + 17, 11),
        th.text(11, th.ink_faint),
        keys,
        160,
    );
    if more > 0 {
        let text = MacText::<48>::of(format_args!("ほか{more}件"));
        let _ = paint::text_right(
            surface,
            sheet.right() - PAD - 2 - right_w - 16,
            th.text_top(top + 17, 12),
            th.text(12, th.ink_soft),
            text.as_str(),
            90,
        );
    }
    for (at, line) in words::sheet_foot(mac).into_iter().enumerate() {
        let room = sheet.w - PAD * 2 - if at == 0 { right_w + 100 } else { 0 };
        let style = th.text(12, if at == 0 { th.ink_soft } else { th.ink_faint });
        let text = fit(line.as_str(), style, room);
        let _ = paint::text(
            surface,
            sheet.x + PAD + 2,
            th.text_top(top + 17 + at as i32 * 19, 12),
            style,
            text.as_str(),
            room,
        );
    }
}

//! The signs of a desk's bar: how the keys are read, what arrived, the
//! network, how busy the machine is, the search and the time, and at the
//! other end the mark of the machine itself. The one the pointer comes to
//! says more on a card under it (`cards.rs`), and from sign to sign the card
//! moves along and changes.
//!
//! This part knows no system: where the signs stand, what each shows of a
//! snapshot, and when a card comes, changes and goes (`ShellBarAimV1`). The
//! running system's part is `ui::shell_bar`.
//!
//! A sign shows a state and no movement, in steps coarse enough that a desk
//! where nothing happens stands still.

mod cards;

use super::config::ShellConfigV1;
use super::format::{self, ShellText};
use super::home;
use super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::notices::ShellNoticeKindV1;
use super::paint::{self, Rgb, Surface};
use super::palette::{self, ShellActionV1, ShellOutcomeV1};
use super::pointer::{ShellHitV1, ShellUiV1, ShellViewV1, Touch};
use super::snapshot::{ShellNetV1, ShellSnapshotV1};
use super::theme::ShellThemeV1;
use super::widgets::{self, Icon};

pub use cards::{
    ShellBarCardV1, ShellBarDoV1, ShellBarPlanV1, ShellBarStepV1, shell_bar_content,
    shell_bar_place, shell_bar_plan, shell_bar_sheet,
};

/// A sign's seat, and the room between two.
const SIGN_W: i32 = 30;
const SIGN_H: i32 = 28;
const GAP: i32 = 2;
/// From the last seat to the edge of the screen.
const END: i32 = 8;
/// Around the words of the clock, and between the date and the time.
const CLOCK_PAD: i32 = 10;
const CLOCK_GAP: i32 = 9;
/// The most the clock takes in any look, at the size a desk's words have
/// (`the_clock_has_its_room_in_every_look`).
const CLOCK_MOST: i32 = 158;
const CLOCK_SCALE: i32 = 125;
/// How round the light behind a sign is.
const SEAT_R: i32 = 8;

/// A sign of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellBarSignV1 {
    /// The mark at the left end: this machine.
    Machine,
    /// Letters or Japanese.
    Input,
    /// There while an update waits.
    Updates,
    Messages,
    Net,
    /// Processors, memory and drawing, as three small bars.
    Work,
    Search,
    Clock,
}

impl ShellBarSignV1 {
    /// From the left to the right.
    pub const ALL: [Self; 8] = [
        Self::Machine,
        Self::Input,
        Self::Updates,
        Self::Messages,
        Self::Net,
        Self::Work,
        Self::Search,
        Self::Clock,
    ];

    /// Whether a press on it leads to a page or a sheet; else it has its
    /// card, which stays then.
    pub const fn leads(self) -> bool {
        !matches!(self, Self::Input | Self::Net | Self::Clock)
    }
}

/// What a press on `sign` does to the shell. What it does beyond that, to
/// its card and to how the keys are read, is the running system's
/// (`ui::shell_bar`).
pub(super) fn pressed(cfg: ShellConfigV1, ui: ShellUiV1, sign: ShellBarSignV1) -> ShellOutcomeV1 {
    let view = |view| palette::shell_act(cfg, ui, ShellActionV1::View(view));
    match sign {
        // Pressed again at home, it clears the home of its windows, or
        // brings back those that went.
        ShellBarSignV1::Machine => view(ShellViewV1::Home),
        ShellBarSignV1::Updates => {
            let mut out = view(ShellViewV1::Updates);
            out.ui.updates.shelf = false;
            out
        }
        ShellBarSignV1::Work => view(ShellViewV1::System),
        ShellBarSignV1::Messages => palette::shell_messages_toggled(cfg, ui),
        ShellBarSignV1::Search => palette::shell_palette_toggled(cfg, ui),
        ShellBarSignV1::Input | ShellBarSignV1::Net | ShellBarSignV1::Clock => {
            ShellOutcomeV1::of(cfg, ui)
        }
    }
}

/// What the bar shows of the pointer, and what the person has seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellBarUiV1 {
    /// Whose card is open.
    pub open: Option<ShellBarSignV1>,
    /// The light behind the sign the pointer is on, where it is on its way
    /// from one to the next: its left edge and its width in pixels of the
    /// screen, and how strong it is, of 255.
    pub wash: Option<(i16, i16, u8)>,
    /// When the messages were last looked at, on the clock of
    /// `ShellSnapshotV1::uptime_ms`.
    pub looked_ms: u64,
}

impl ShellBarUiV1 {
    pub const REST: Self = Self {
        open: None,
        wash: None,
        looked_ms: 0,
    };
}

// ---- where the signs stand ---------------------------------------------------

/// The seat of the mark.
pub(super) const MARK_SEAT: ShellRect = ShellRect {
    x: 9,
    y: (TOP_H - SIGN_H) / 2,
    w: SIGN_W,
    h: SIGN_H,
};

/// All the room the signs at the right end may take.
pub(super) fn strip_rect(layout: &ShellLayoutV1) -> ShellRect {
    let count = ShellBarSignV1::ALL.len() as i32 - 2;
    let w = count * (SIGN_W + GAP) + clock_most(&layout.theme);
    ShellRect {
        x: layout.w - END - w,
        y: MARK_SEAT.y,
        w,
        h: SIGN_H,
    }
}

fn clock_most(th: &ShellThemeV1) -> i32 {
    CLOCK_MOST * (th.font_scale as i32).max(CLOCK_SCALE) / CLOCK_SCALE
}

/// The date and the time as the clock says them: "12月30日 水", "15:31".
fn clock_words(snap: &ShellSnapshotV1, offset: i16) -> Option<(ShellText, ShellText)> {
    if snap.wall_clock_s == 0 {
        return None;
    }
    let local = format::local_seconds(snap.wall_clock_s, offset);
    let date = home::date_line(local);
    Some((
        format::plain(date.as_str().trim_end_matches("曜日")),
        format::clock_hm(local),
    ))
}

/// How wide the clock's seat is. Every figure counts as the widest one, so
/// that nothing moves from one minute to the next.
fn clock_width(th: &ShellThemeV1, words: &Option<(ShellText, ShellText)>) -> i32 {
    let Some((date, time)) = words else {
        return SIGN_W;
    };
    let still = |words: &ShellText| {
        let mut out = ShellText::EMPTY;
        for ch in words.as_str().chars() {
            let ch = if ch.is_ascii_digit() { '0' } else { ch };
            let _ = core::fmt::Write::write_char(&mut out, ch);
        }
        out
    };
    let style = th.text(13, [0; 3]);
    paint::measure(still(date).as_str(), style)
        + CLOCK_GAP
        + paint::measure(still(time).as_str(), style.semibold())
        + CLOCK_PAD * 2
}

/// The signs that are there now, each with its seat, from the right to the
/// left.
fn seats(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
) -> impl Iterator<Item = (ShellBarSignV1, ShellRect)> {
    let words = clock_words(snap, layout.utc_offset_min);
    let clock_w = clock_width(&layout.theme, &words);
    let waits = snap.update_waits;
    let mut right = layout.w - END;
    ShellBarSignV1::ALL
        .into_iter()
        .rev()
        .filter(move |sign| *sign != ShellBarSignV1::Updates || waits)
        .map(move |sign| {
            let w = match sign {
                ShellBarSignV1::Machine => return (sign, MARK_SEAT),
                ShellBarSignV1::Clock => clock_w,
                _ => SIGN_W,
            };
            let seat = ShellRect {
                x: right - w,
                y: MARK_SEAT.y,
                w,
                h: SIGN_H,
            };
            right = seat.x - GAP;
            (sign, seat)
        })
}

/// The seat of `sign`; `None` while it is not there.
pub(super) fn seat_of(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    sign: ShellBarSignV1,
) -> Option<ShellRect> {
    seats(layout, snap)
        .find(|(own, _)| *own == sign)
        .map(|(_, seat)| seat)
}

/// The sign at (`x`, `y`) of the bar. A seat has the bar's whole height, the
/// room up to the next one, and at the ends everything up to the edge: who
/// throws the pointer into a corner meets a sign.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellBarSignV1> {
    layout.desk?;
    if !(0..TOP_H).contains(&y) || !(0..layout.w).contains(&x) {
        return None;
    }
    if x < MARK_SEAT.right() {
        return Some(ShellBarSignV1::Machine);
    }
    seats(layout, snap)
        .filter(|(sign, _)| *sign != ShellBarSignV1::Machine)
        .find(|(_, seat)| x >= seat.x)
        .map(|(sign, _)| sign)
}

/// `hit` in pixels of the screen, for the running desktop.
pub fn shell_bar_sign_at(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellBarSignV1> {
    let map = layout.pixels();
    hit(&layout.in_units(), snap, map.unit_x(x), map.unit_y(y))
}

/// Where the light behind `sign` lies: its left edge and its width in
/// pixels of the screen.
pub fn shell_bar_wash(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    sign: ShellBarSignV1,
) -> Option<(i32, i32)> {
    let seat = seat_of(&layout.in_units(), snap, sign)?;
    let place = layout.pixels().place(seat);
    Some((place.x, place.w))
}

// ---- what the signs show -------------------------------------------------------

/// How much of a whole, in as many steps as a small bar has: something is
/// never nothing.
const STEPS: u32 = 7;

fn steps(permille: u32) -> u8 {
    (permille.min(1000) * STEPS).div_ceil(1000) as u8
}

/// Processors, memory and drawing, in steps.
fn work(snap: &ShellSnapshotV1) -> [u8; 3] {
    let busy = snap.work.busy().map_or(0, u32::from);
    let memory = cards::memory_permille(snap).unwrap_or(0);
    // A little that comes and goes is no work to be shown: the bars of a
    // desk nobody uses stand still.
    [
        if busy < 40 { 0 } else { steps(busy) },
        steps(memory),
        steps(cards::drawing_permille(snap)),
    ]
}

/// What arrived since the messages were looked at, by its color.
fn told(snap: &ShellSnapshotV1) -> Option<ShellNoticeKindV1> {
    let since = snap.ui.bar.looked_ms;
    let news = snap.notices.as_slice();
    let news = news.iter().filter(|notice| notice.at_ms > since);
    // What went wrong is not hidden behind what came after it.
    news.clone()
        .find(|notice| notice.kind == ShellNoticeKindV1::Attention)
        .or(news.clone().next())
        .map(|notice| notice.kind)
}

/// What the strip shows of a snapshot: it is drawn again when this changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct State {
    open: Option<ShellBarSignV1>,
    /// Whose page or sheet the desk shows.
    on: Option<ShellBarSignV1>,
    wash: Option<(i16, i16, u8)>,
    touched: Option<(ShellBarSignV1, Touch)>,
    kana: bool,
    waits: bool,
    told: Option<ShellNoticeKindV1>,
    net: ShellNetV1,
    work: [u8; 3],
    minute: u64,
}

/// The sign that led to what the desk shows now, or would.
fn led(snap: &ShellSnapshotV1) -> Option<ShellBarSignV1> {
    let ui = &snap.ui;
    match (ui.palette.as_ref().map(|open| open.sheet()), ui.view) {
        (Some(palette::ShellSheetV1::Commands), _) => Some(ShellBarSignV1::Search),
        (Some(palette::ShellSheetV1::Messages), _) => Some(ShellBarSignV1::Messages),
        (Some(_), _) => None,
        (None, ShellViewV1::Updates) if !ui.updates.shelf => Some(ShellBarSignV1::Updates),
        (None, ShellViewV1::System) => Some(ShellBarSignV1::Work),
        _ => None,
    }
}

/// The sign the pointer is on, and how.
fn touched(snap: &ShellSnapshotV1) -> Option<(ShellBarSignV1, Touch)> {
    let ShellHitV1::Sign(sign) = snap.ui.hover else {
        return None;
    };
    Some((sign, snap.ui.touch(snap.ui.hover)))
}

/// Whether the light lies behind the mark, or else behind one of the strip.
fn at_mark(wash: (i16, i16, u8), layout: &ShellLayoutV1) -> bool {
    i32::from(wash.0) < layout.w / 4
}

pub(super) fn state(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> State {
    let mark = |sign: ShellBarSignV1| sign == ShellBarSignV1::Machine;
    State {
        open: snap.ui.bar.open.filter(|sign| !mark(*sign)),
        on: led(snap),
        wash: snap.ui.bar.wash.filter(|wash| !at_mark(*wash, layout)),
        touched: touched(snap).filter(|(sign, _)| !mark(*sign)),
        kana: snap.input.kana,
        waits: snap.update_waits,
        told: told(snap),
        net: snap.net,
        work: work(snap),
        minute: snap.wall_clock_s / 60,
    }
}

/// The same of the mark at the other end.
pub(super) fn mark_state(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Option<(i16, i16, u8)> {
    snap.ui.bar.wash.filter(|wash| at_mark(*wash, layout))
}

// ---- drawing ----------------------------------------------------------------

/// The light behind a sign, wherever it is on its way.
fn wash(surface: &mut Surface<'_>, (x, w, share): (i16, i16, u8)) {
    let th = surface.th;
    // Its place is in pixels: it glides, and a unit is more than one.
    let seat = |unit: &dyn Fn(i32) -> i32| ShellRect {
        x: i32::from(x),
        y: unit(MARK_SEAT.y),
        w: i32::from(w),
        h: unit(SIGN_H),
    };
    let alpha = (u32::from(share) * if th.outlined() { 60 } else { 28 } / 255) as u8;
    if let Some((mut dense, map)) = surface.dense() {
        let r = seat(&|units| map.scale.px(units));
        let radius = map.scale.px(SEAT_R);
        paint::fill_round_rect(&mut dense, r, radius, th.line, alpha);
        return;
    }
    paint::fill_round_rect(surface, seat(&|units| units), SEAT_R, th.line, alpha);
}

/// The light behind the mark; the mark itself is drawn over it.
pub(super) fn draw_mark_seat(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
) {
    if let Some(at) = mark_state(layout, snap) {
        wash(surface, at);
    }
}

/// The signs at the right end, on the sky.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let shown = state(layout, snap);
    if let Some(at) = shown.wash {
        wash(surface, at);
    }
    for (sign, seat) in seats(layout, snap) {
        let touch = shown
            .touched
            .filter(|(own, _)| *own == sign)
            .map_or(Touch::Rest, |(_, touch)| touch);
        let on = shown.on == Some(sign);
        if on {
            // Where a person is: the light stays behind it.
            let alpha = if th.outlined() { 60 } else { 24 };
            paint::fill_round_rect(surface, seat, SEAT_R, th.line, alpha);
        }
        let lit = on || shown.open == Some(sign) || touch != Touch::Rest;
        let ink = if lit { th.ink } else { th.ink_soft };
        let cx = seat.x + seat.w / 2;
        let cy = seat.y + seat.h / 2 + i32::from(touch == Touch::Pressed);
        match sign {
            ShellBarSignV1::Machine => {}
            ShellBarSignV1::Input => draw_input(surface, (cx, cy), shown.kana, ink, live),
            ShellBarSignV1::Updates => {
                widgets::icon(surface, Icon::Parcel, cx, cy, ink);
                draw_dot(surface, (cx + 8, cy - 8), live);
            }
            ShellBarSignV1::Messages => {
                widgets::icon(surface, Icon::Bell, cx, cy, ink);
                if let Some(kind) = shown.told {
                    draw_dot(surface, (cx + 7, cy - 7), kind.color(&th, live));
                }
            }
            ShellBarSignV1::Net => draw_net(surface, (cx, cy), shown.net, ink),
            ShellBarSignV1::Work => draw_work(surface, (cx, cy), shown.work, ink),
            ShellBarSignV1::Search => widgets::icon(surface, Icon::Search, cx, cy, ink),
            ShellBarSignV1::Clock => draw_clock(surface, layout, snap, seat, (cy, lit)),
        }
    }
}

/// Something new, at the upper right of a sign: a dot in a gap of its own.
fn draw_dot(surface: &mut Surface<'_>, (x, y): (i32, i32), color: Rgb) {
    let sky = surface.th.bar;
    paint::fill_circle(surface, x as f32, y as f32, 4.6, sky, 235);
    paint::fill_circle(surface, x as f32, y as f32, 3.0, color, 255);
}

/// A key's cap with the letter that is typed: filled while it is Japanese.
fn draw_input(surface: &mut Surface<'_>, (cx, cy): (i32, i32), kana: bool, ink: Rgb, live: Rgb) {
    let th = surface.th;
    let cap = ShellRect {
        x: cx - 9,
        y: cy - 9,
        w: 18,
        h: 18,
    };
    let (letter, color) = if kana {
        paint::fill_round_rect(surface, cap, 5, live, 235);
        ("\u{3042}", th.bar)
    } else {
        paint::fill_round_rect(surface, cap, 5, ink, 30);
        paint::stroke_round_rect(surface, cap, 5, ink, 150);
        ("A", ink)
    };
    let style = th.text(10, color).semibold();
    let w = paint::measure(letter, style);
    let _ = paint::text(
        surface,
        cx - w / 2,
        th.text_top(cy, 10),
        style,
        letter,
        w + 2,
    );
}

/// The network: faint while nothing goes through it, and struck out where
/// there is nothing to go through.
fn draw_net(surface: &mut Surface<'_>, (cx, cy): (i32, i32), net: ShellNetV1, ink: Rgb) {
    let sky = surface.th.bar;
    let there = matches!(net, ShellNetV1::Running | ShellNetV1::RunningCardUnknown);
    let ink = if there {
        ink
    } else {
        paint::mix(sky, ink, 0.55)
    };
    widgets::icon(surface, Icon::Net, cx, cy, ink);
    if matches!(net, ShellNetV1::NoCard | ShellNetV1::Stopped) {
        let (x, y) = (cx as f32, cy as f32);
        let (from, to) = ((x - 8.5, y - 8.5), (x + 8.5, y + 8.5));
        paint::line(surface, from, to, 4.4, sky, 255);
        paint::line(surface, from, to, 1.6, ink, 255);
    }
}

/// Three small bars that fill from below.
fn draw_work(surface: &mut Surface<'_>, (cx, cy): (i32, i32), work: [u8; 3], ink: Rgb) {
    let th = surface.th;
    const HIGH: i32 = STEPS as i32 * 2;
    for (at, lit) in work.into_iter().enumerate() {
        let bar = ShellRect {
            x: cx - 9 + at as i32 * 7,
            y: cy - HIGH / 2,
            w: 4,
            h: HIGH,
        };
        paint::fill_round_rect(surface, bar, 1, ink, 52);
        let lit = i32::from(lit);
        if lit == 0 {
            continue;
        }
        let full = lit >= STEPS as i32 - 1;
        let color = if full { th.attention } else { ink };
        let part = ShellRect {
            y: bar.bottom() - lit * 2,
            h: lit * 2,
            ..bar
        };
        paint::fill_round_rect(surface, part, 1, color, 255);
    }
}

fn draw_clock(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    seat: ShellRect,
    (cy, lit): (i32, bool),
) {
    let th = surface.th;
    let Some((date, time)) = clock_words(snap, layout.utc_offset_min) else {
        let ink = if lit { th.ink } else { th.ink_soft };
        widgets::icon(surface, Icon::Clock, seat.x + seat.w / 2, cy, ink);
        return;
    };
    let top = th.text_top(cy, 13);
    let time_w = paint::text_right(
        surface,
        seat.right() - CLOCK_PAD,
        top,
        th.text(13, th.ink).semibold(),
        time.as_str(),
        80,
    );
    let _ = paint::text_right(
        surface,
        seat.right() - CLOCK_PAD - time_w - CLOCK_GAP,
        top,
        th.text(13, if lit { th.ink } else { th.ink_soft }),
        date.as_str(),
        seat.w - time_w - CLOCK_GAP - CLOCK_PAD,
    );
}

// ---- when a card comes and goes ------------------------------------------------

/// How long the pointer rests on a sign before its card comes, how long on
/// another one before the open card goes over to it, and how long it may be
/// away from both before the card goes.
const OPENS_MS: u64 = 140;
const TURNS_MS: u64 = 60;
const LEAVES_MS: u64 = 240;
/// How long it rests on another sign after a press that led to a page or a
/// sheet: it is on its way there, over the signs beside the one pressed.
const AFTER_MS: u64 = 450;
/// How far it may drift, in the shell's units, and still rest.
const DRIFT: i32 = 5;

/// Which card is open, from where the pointer is and was.
///
/// Passing over the signs opens nothing, however slowly: a card comes for a
/// pointer that rests. While a card is open, the next sign takes it over at
/// once, but not so fast that the way down to the card cannot lead past a
/// neighbor. A press on a sign that has only its card keeps that open until
/// the next press; after one that led to a page or a sheet the card stays
/// away until the pointer has left the sign, and the others wait longer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellBarAimV1 {
    open: Option<ShellBarSignV1>,
    pinned: bool,
    over: Option<Over>,
    /// Since when it is on neither a sign nor the card.
    left: Option<u64>,
    hushed: Option<ShellBarSignV1>,
    /// A press led somewhere, and the pointer has not left the signs since.
    led: bool,
}

/// The sign the pointer is on, where it rests there, and since when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Over {
    sign: ShellBarSignV1,
    place: (i32, i32),
    since: u64,
}

impl Over {
    /// Whether it still rests with the pointer at `place`.
    fn rests(&self, place: (i32, i32)) -> bool {
        let far = |a: i32, b: i32| (a - b).abs() > DRIFT;
        !far(self.place.0, place.0) && !far(self.place.1, place.1)
    }
}

impl ShellBarAimV1 {
    pub const REST: Self = Self {
        open: None,
        pinned: false,
        over: None,
        left: None,
        hushed: None,
        led: false,
    };

    pub const fn open(&self) -> Option<ShellBarSignV1> {
        self.open
    }

    /// Whether the card stays until it is put away.
    pub const fn is_pinned(&self) -> bool {
        self.pinned && self.open.is_some()
    }

    /// The pointer is at `now_ms` on a sign, and where in the shell's units,
    /// on the open card, or on neither.
    pub fn at(
        mut self,
        on: Option<(ShellBarSignV1, (i32, i32))>,
        on_card: bool,
        now_ms: u64,
    ) -> Self {
        if on.map(|(sign, _)| sign) != self.hushed {
            self.hushed = None;
        }
        self.led &= on.is_some();
        let turns = self.open.is_some();
        self.over =
            on.filter(|(sign, _)| self.hushed != Some(*sign))
                .map(|(sign, place)| match self.over {
                    // Among the signs of an open card it need not rest.
                    Some(over) if over.sign == sign && (turns || over.rests(place)) => over,
                    _ => Over {
                        sign,
                        place,
                        since: now_ms,
                    },
                });
        self.left = match self.open {
            Some(_) if self.over.is_none() && !on_card && !self.pinned => {
                self.left.or(Some(now_ms))
            }
            _ => None,
        };
        if let Some(over) = self.over
            && self.open != Some(over.sign)
            && now_ms.saturating_sub(over.since) >= self.waits()
        {
            self.open = Some(over.sign);
        }
        if self
            .left
            .is_some_and(|left| now_ms.saturating_sub(left) >= LEAVES_MS)
        {
            return Self {
                over: self.over,
                hushed: self.hushed,
                led: self.led,
                ..Self::REST
            };
        }
        self
    }

    /// How long the pointer rests on a sign that is not the open one's.
    const fn waits(&self) -> u64 {
        if self.open.is_some() {
            TURNS_MS
        } else if self.led {
            AFTER_MS
        } else {
            OPENS_MS
        }
    }

    /// `sign`, which has nothing but its card, was pressed: the card comes at
    /// once and stays, or goes if it did stay.
    pub fn pressed(self, sign: ShellBarSignV1) -> Self {
        if self.is_pinned() && self.open == Some(sign) {
            return self.led(sign);
        }
        Self {
            open: Some(sign),
            pinned: true,
            ..Self::REST
        }
    }

    /// A press on `sign` led to a page or a sheet.
    pub fn led(self, sign: ShellBarSignV1) -> Self {
        Self {
            hushed: Some(sign),
            led: true,
            ..Self::REST
        }
    }

    /// The card goes: Esc, a press beside it, or something else in front.
    pub fn closed(self) -> Self {
        Self {
            hushed: self.over.map(|over| over.sign).or(self.hushed),
            led: self.led,
            ..Self::REST
        }
    }

    /// When it next changes without the pointer moving.
    pub fn deadline(&self) -> Option<u64> {
        let comes = self
            .over
            .filter(|over| self.open != Some(over.sign))
            .map(|over| over.since + self.waits());
        let goes = self.left.map(|left| left + LEAVES_MS);
        match (comes, goes) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (one, other) => one.or(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::theme::{ShellFontV1, ShellThemePresetV1};
    use super::*;
    use ShellBarSignV1 as S;

    /// The pointer on the middle of `sign`.
    fn on(sign: S) -> Option<(S, (i32, i32))> {
        Some((sign, (900 + 32 * sign as i32, 20)))
    }

    #[test]
    fn the_clock_has_its_room_in_every_look() {
        let mut widest = 0;
        for preset in ShellThemePresetV1::ALL {
            for font in ShellFontV1::ALL {
                for scale in [85, 100, 120] {
                    let mut th = preset.theme();
                    (th.font, th.font_scale) = (font, scale);
                    let th = th.at_desk();
                    let words = |date: &str| Some((format::plain(date), format::plain("20:08")));
                    let w = clock_width(&th, &words("12月30日 水"));
                    // It keeps its place whatever the figures are.
                    assert_eq!(w, clock_width(&th, &words("11月11日 水")));
                    let most = clock_most(&th);
                    assert!(w <= most, "{preset:?} {font:?} {scale}%: {w} of {most}");
                    if scale == 100 {
                        widest = widest.max(w);
                    }
                }
            }
        }
        // And no more than one look needs.
        assert!(widest > CLOCK_MOST * 9 / 10, "{widest}");
    }

    #[test]
    fn a_card_waits_for_a_pointer_that_stays() {
        let aim = ShellBarAimV1::REST.at(on(S::Net), false, 1_000);
        assert_eq!(aim.open(), None);
        assert_eq!(aim.deadline(), Some(1_000 + OPENS_MS));
        // Passing by opens nothing.
        let passed = aim.at(on(S::Work), false, 1_100).at(None, false, 1_160);
        assert_eq!((passed.open(), passed.deadline()), (None, None));
        let open = aim.at(on(S::Net), false, 1_000 + OPENS_MS);
        assert_eq!((open.open(), open.deadline()), (Some(S::Net), None));
    }

    #[test]
    fn an_open_card_goes_along_and_is_kept_on_the_way_down() {
        let open = ShellBarAimV1::REST
            .at(on(S::Net), false, 0)
            .at(on(S::Net), false, 200);
        // The next sign takes it over soon.
        let next = open.at(on(S::Work), false, 300);
        assert_eq!(next.open(), Some(S::Net));
        assert_eq!(next.deadline(), Some(300 + TURNS_MS));
        assert_eq!(
            next.at(on(S::Work), false, 300 + TURNS_MS).open(),
            Some(S::Work)
        );
        // Past a neighbor and on to the card: it is still the first one's.
        let down = next.at(None, true, 330);
        assert_eq!((down.open(), down.deadline()), (Some(S::Net), None));
        // Away from both it goes, but not at once.
        let away = down.at(None, false, 500);
        assert_eq!(away.deadline(), Some(500 + LEAVES_MS));
        assert_eq!(away.at(None, true, 700).open(), Some(S::Net));
        assert_eq!(away.at(None, false, 500 + LEAVES_MS).open(), None);
    }

    #[test]
    fn a_press_keeps_a_card_and_the_next_one_puts_it_away() {
        let kept = ShellBarAimV1::REST
            .at(on(S::Clock), false, 0)
            .pressed(S::Clock);
        assert!(kept.is_pinned());
        let far = kept.at(None, false, 10).at(None, false, 60_000);
        assert_eq!((far.open(), far.deadline()), (Some(S::Clock), None));
        // As among menus, a kept card goes along to the next sign.
        let along = far
            .at(on(S::Net), false, 60_100)
            .at(on(S::Net), false, 60_200);
        assert_eq!(along.open(), Some(S::Net));
        assert!(along.is_pinned());
        let gone = far.at(on(S::Clock), false, 60_000).pressed(S::Clock);
        assert_eq!(gone.open(), None);
        // It does not come back under a pointer that has not moved.
        assert_eq!(gone.at(on(S::Clock), false, 70_000).open(), None);
    }

    #[test]
    fn a_pointer_on_its_way_over_the_signs_opens_nothing() {
        // Slowly along the bar, a sign takes longer than a card waits.
        let mut aim = ShellBarAimV1::REST;
        for step in 0..40u64 {
            let x = 900 + 2 * step as i32;
            let sign = if step < 16 { S::Net } else { S::Work };
            aim = aim.at(Some((sign, (x, 20))), false, 1_000 + step * 30);
            assert_eq!(aim.open(), None, "at step {step}");
        }
        // Where it stops the card comes; a hand that trembles rests.
        let stopped = 1_000 + 39 * 30;
        for step in 1..5u64 {
            let x = 978 + (step % 2) as i32 * 3;
            aim = aim.at(Some((S::Work, (x, 21))), false, stopped + step * 30);
        }
        assert_eq!(aim.open(), None);
        let rests = aim.at(Some((S::Work, (979, 20))), false, stopped + 30 + OPENS_MS);
        assert_eq!(rests.open(), Some(S::Work));
    }

    #[test]
    fn a_press_that_led_somewhere_hushes_its_sign_until_it_is_left() {
        let led = ShellBarAimV1::REST
            .at(on(S::Search), false, 0)
            .at(on(S::Search), false, 500)
            .led(S::Search);
        assert_eq!(led.open(), None);
        let still = led.at(on(S::Search), false, 5_000);
        assert_eq!((still.open(), still.deadline()), (None, None));
        let back = still
            .at(None, false, 5_100)
            .at(on(S::Search), false, 5_200)
            .at(on(S::Search), false, 5_400);
        assert_eq!(back.open(), Some(S::Search));
        // Another sign is not hushed. It lies on the way to what the press
        // led to, and waits longer until the pointer has left the signs.
        let other = led.at(on(S::Clock), false, 600);
        assert_eq!(other.deadline(), Some(600 + AFTER_MS));
        assert_eq!(other.at(on(S::Clock), false, 600 + OPENS_MS).open(), None);
        let asked = other.at(on(S::Clock), false, 600 + AFTER_MS);
        assert_eq!(asked.open(), Some(S::Clock));
        let again = other.at(None, false, 700).at(on(S::Clock), false, 800);
        assert_eq!(again.deadline(), Some(800 + OPENS_MS));
        // Put away by a key, a card stays away as long.
        let closed = back.closed();
        assert_eq!(closed.at(on(S::Search), false, 9_000).open(), None);
    }

    #[test]
    fn a_small_bar_shows_a_little_and_never_all_too_soon() {
        assert_eq!(
            [0, 1, 143, 500, 999, 1000, 4000].map(steps),
            [0, 1, 2, 4, 7, 7, 7]
        );
    }
}

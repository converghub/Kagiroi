//! date-picker（日付を選ぶ）: the day whose records are looked at, from a
//! month's calendar that opens under the field. The days that have
//! records have a dot; today has a ring; the days still to come cannot be
//! chosen. The ring of the keys slides from day to day; past the first or
//! the last day of the month the month changes and the days slide in from
//! the side they come from. Chosen, the calendar goes back and the field
//! and the count of the records make way for the new day's.
//!
//! This file also holds the calendar the overlay group's date pickers
//! share: days as numbers, the month's grid, and drawing it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets;
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::opener_width;
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging, ticker_ms,
};

// ---- days and months --------------------------------------------------------------

/// A day as the number of days since 1970-01-01.
pub(in super::super) const fn day_of(y: i32, m: u32, d: u32) -> i32 {
    // Days from the civil date, the proleptic Gregorian calendar.
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as i32;
    era * 146_097 + doe - 719_468
}

/// The year, month and day of day `n`.
pub(in super::super) const fn date_of(n: i32) -> (i32, u32, u32) {
    let z = n + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// The day of the week of day `n`: 0 Sunday to 6 Saturday.
pub(in super::super) const fn weekday(n: i32) -> usize {
    (n + 4).rem_euclid(7) as usize
}

/// The first day of the month of day `n`, and how many days it has.
pub(in super::super) const fn month_of(n: i32) -> (i32, u32) {
    let (y, m, _) = date_of(n);
    let first = day_of(y, m, 1);
    let next = if m == 12 {
        day_of(y + 1, 1, 1)
    } else {
        day_of(y, m + 1, 1)
    };
    (first, (next - first) as u32)
}

pub(in super::super) const WEEKDAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];

/// The day the samples take as today, and the first day they reach.
pub(in super::super) const TODAY: i32 = day_of(2026, 12, 8);
pub(in super::super) const FIRST: i32 = day_of(2026, 9, 1);

/// True when day `n` has records in the samples: every day up to today,
/// except a few when the guest was not running.
pub(in super::super) const fn has_records(n: i32) -> bool {
    n <= TODAY && (n * 7) % 11 != 3
}

/// How many records day `n` has in the samples.
pub(in super::super) const fn records(n: i32) -> u32 {
    if !has_records(n) {
        return 0;
    }
    900 + ((n * 37) % 23) as u32 * 31 + if n == TODAY { 120 } else { 0 }
}

/// How a calendar marks a day besides its number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct DayLook {
    /// In the chosen range, or the chosen day: 0.0 to 1.0 of the way.
    pub chosen: f32,
    /// An end of a range (washed stronger).
    pub end: bool,
    pub band: f32,
}

/// The size of a day's cell.
pub(in super::super) fn cell_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 28), scaled(th, 22))
}

/// How large a calendar is: its head, the days of the week and six weeks.
pub(in super::super) fn calendar_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = cell_size(th);
    (w * 7, scaled(th, 24) + scaled(th, 18) + h * 6)
}

/// Where day `n` of the month that starts at `first` stands in a calendar
/// at `at`.
pub(in super::super) fn day_rect(
    th: &ShellThemeV1,
    at: ShellRect,
    first: i32,
    n: i32,
) -> ShellRect {
    let (w, h) = cell_size(th);
    let slot = weekday(first) as i32 + (n - first);
    ShellRect {
        x: at.x + (slot % 7) * w,
        y: at.y + scaled(th, 24) + scaled(th, 18) + (slot / 7) * h,
        w,
        h,
    }
}

/// Draws the days of the month that starts at `first` in the calendar at
/// `at`, moved `dx` to the side and at `strength`: their numbers, the dot
/// of those with records, today's ring, and each day as `look` marks it.
pub(in super::super) fn draw_days(
    surface: &mut Surface<'_>,
    at: ShellRect,
    first: i32,
    dx: i32,
    strength: f32,
    ground: Rgb,
    accent: Rgb,
    look: impl Fn(i32) -> DayLook,
) {
    let th = surface.th;
    let (_, days) = month_of(first);
    for n in first..first + days as i32 {
        let mut c = day_rect(&th, at, first, n);
        c.x += dx;
        let l = look(n);
        if l.band > 0.0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    y: c.y + 2,
                    h: c.h - 4,
                    ..c
                },
                accent,
                (34.0 * l.band * strength) as u8,
            );
        }
        if l.chosen > 0.0 {
            let pill = kit::grown(c, -2);
            paint::fill_round_rect(
                surface,
                pill,
                pill.h / 2,
                accent,
                ((if l.end { 110.0 } else { 70.0 }) * l.chosen * strength) as u8,
            );
        }
        if n == TODAY {
            paint::stroke_round_rect(
                surface,
                kit::grown(c, -2),
                (c.h - 4) / 2,
                kit::faded(ground, th.ink_faint, strength),
                200,
            );
        }
        let (_, _, d) = date_of(n);
        let label = super::super::super::format::text(format_args!("{d}"));
        let ink = if n > TODAY {
            th.ink_dim
        } else if l.chosen > 0.5 {
            th.ink
        } else {
            th.ink_soft
        };
        let style = kit::digits(th.text(12, kit::faded(ground, ink, strength)));
        let w = paint::measure(label.as_str(), style);
        let _ = paint::text(
            surface,
            c.x + (c.w - w) / 2,
            th.text_top(c.y + c.h / 2 - 1, 12),
            style,
            label.as_str(),
            w + 1,
        );
        if has_records(n) {
            paint::fill_circle(
                surface,
                (c.x + c.w / 2) as f32,
                (c.bottom() - 3) as f32,
                1.2,
                kit::faded(ground, th.ink_faint, strength),
                255,
            );
        }
    }
}

/// The head of a calendar at `at`: the month, making way for another when
/// it changes, and the days of the week.
pub(in super::super) fn draw_head(
    surface: &mut Surface<'_>,
    at: ShellRect,
    first: i32,
    before: Option<i32>,
    t: f32,
) {
    let th = surface.th;
    let month = |n: i32| {
        let (y, m, _) = date_of(n);
        super::super::super::format::text(format_args!("{y} 年 {m} 月"))
    };
    let now = month(first);
    let was = before.map(month);
    let style = th.text(13, th.ink).semibold();
    let cy = at.y + scaled(&th, 11);
    let clip = ShellRect {
        x: at.x,
        y: at.y,
        w: at.w - scaled(&th, 50),
        h: scaled(&th, 22),
    };
    let forward = before.is_some_and(|b| b < first);
    let travel = super::super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0
        * if forward { 0.7 } else { -0.7 };
    kit::text_swap(
        surface,
        clip,
        at.x + scaled(&th, 4),
        th.text_top(cy, 13),
        was.as_ref()
            .filter(|w| w.as_str() != now.as_str())
            .map(|w| (w.as_str(), style)),
        (now.as_str(), style),
        t,
        travel,
        th.card,
    );
    // The months either side: drawn, worked by the arrows past the ends.
    for (k, x) in [at.right() - scaled(&th, 34), at.right() - scaled(&th, 12)]
        .iter()
        .enumerate()
    {
        let d = scaled(&th, 4) as f32;
        let (cx, cy) = (*x as f32, cy as f32);
        let s = if k == 0 { 1.0 } else { -1.0 };
        paint::line(
            surface,
            (cx + d * 0.5 * s, cy - d),
            (cx - d * 0.5 * s, cy),
            1.4,
            th.ink_soft,
            255,
        );
        paint::line(
            surface,
            (cx - d * 0.5 * s, cy),
            (cx + d * 0.5 * s, cy + d),
            1.4,
            th.ink_soft,
            255,
        );
    }
    let (w, _) = cell_size(&th);
    for (k, name) in WEEKDAYS.iter().enumerate() {
        let style = th.text(11, th.ink_faint);
        let nw = paint::measure(name, style);
        let _ = paint::text(
            surface,
            at.x + k as i32 * w + (w - nw) / 2,
            th.text_top(at.y + scaled(&th, 24) + scaled(&th, 9), 11),
            style,
            name,
            nw + 1,
        );
    }
}

/// The ring of the keys, sliding from `from` to `to` (`t` of the way), in
/// the calendar at `at` of the month that starts at `first`.
pub(in super::super) fn draw_ring(
    surface: &mut Surface<'_>,
    at: ShellRect,
    first: i32,
    from: Option<i32>,
    to: i32,
    t: f32,
    color: Rgb,
) {
    let th = surface.th;
    let target = day_rect(&th, at, first, to);
    let r = match from {
        Some(f) if t < 1.0 && month_of(f).0 == first => {
            super::hover_card::between(day_rect(&th, at, first, f), target, t)
        }
        _ => target,
    };
    let ring = kit::grown(r, -1);
    paint::stroke_round_rect(surface, ring, ring.h / 2, color, 255);
}

// ---- the sample: the day of the records --------------------------------------------

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 272))
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 4),
        w: opener_width(th, "2026-12-08（火）"),
        h: scaled(th, 28),
    }
}

fn sheet_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let (w, h) = calendar_size(th);
    place(
        field_rect(th, r),
        (w + scaled(th, 24), h + scaled(th, 24)),
        r,
        Side::Below,
        Align::Start,
        scaled(th, 6),
    )
    .0
}

fn calendar_in(th: &ShellThemeV1, s: ShellRect) -> ShellRect {
    let (w, h) = calendar_size(th);
    ShellRect {
        x: s.x + scaled(th, 12),
        y: s.y + scaled(th, 12),
        w,
        h,
    }
}

const KEYS: [&str; 7] = ["←", "→", "↑", "↓", "今日", "Enter", "Esc"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 7] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the day the ring is on and the chosen day, as days
/// from `FIRST`; `was` keeps where the ring was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    ring: i32,
    chosen: i32,
}

impl Value {
    const fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self {
                ring: TODAY,
                chosen: TODAY,
            };
        }
        Self {
            ring: FIRST + (v & 0x7F) as i32,
            chosen: FIRST + ((v >> 7) & 0x7F) as i32,
        }
    }

    const fn packed(self) -> u16 {
        0x8000 | (self.ring - FIRST) as u16 & 0x7F | (((self.chosen - FIRST) as u16 & 0x7F) << 7)
    }
}

/// The last day the sample reaches.
const LAST: i32 = day_of(2026, 12, 31);

struct Shown {
    value: Value,
    /// Where the ring was before it last moved, and how long ago.
    ring_was: Option<i32>,
    moved_ms: u64,
    /// The day chosen before, while the field makes way.
    chosen_was: Option<i32>,
    chosen_since: u64,
    open: f32,
    opened: bool,
    refused: bool,
    disabled: bool,
    field: (f32, bool),
}

const STEP_MS: u64 = 560;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value);
        let opened = look.spring.to > 0.0;
        let done = look.state == ShellPartStateV1::Done;
        return Shown {
            value,
            ring_was: (look.was & 0x8000 != 0).then(|| Value::of(look.was).ring),
            moved_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            chosen_was: done.then(|| Value::of(look.was).chosen),
            chosen_since: if done && clock != 0 {
                look.since_ms
            } else {
                REST
            },
            open: open_at(look.spring, clock),
            opened,
            refused: look.state == ShellPartStateV1::Failed,
            disabled: false,
            field: if opened {
                (0.0, false)
            } else {
                popover::touched(look, 0)
            },
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let start = Value {
        ring: TODAY,
        chosen: TODAY,
    };
    let base = Shown {
        value: start,
        ring_was: None,
        moved_ms: REST,
        chosen_was: None,
        chosen_since: REST,
        open: 0.0,
        opened: false,
        refused: false,
        disabled: false,
        field: (0.0, false),
    };
    let earlier = day_of(2026, 12, 1);
    match look.state {
        ShellPartStateV1::Hover => Shown {
            field: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            field: (1.0, true),
            ..base
        },
        // Open; then the keys go a week back.
        ShellPartStateV1::Running => {
            let moved = since == REST || since >= STEP_MS;
            Shown {
                value: Value {
                    ring: if moved { earlier } else { TODAY },
                    chosen: TODAY,
                },
                ring_was: Some(TODAY),
                moved_ms: if since == REST || !moved {
                    REST
                } else {
                    since - STEP_MS
                },
                open: swing(look, true, 0),
                opened: true,
                ..base
            }
        }
        // A week before was chosen: the calendar goes back, the field and
        // the count make way.
        ShellPartStateV1::Done => Shown {
            value: Value {
                ring: earlier,
                chosen: earlier,
            },
            chosen_was: Some(TODAY),
            chosen_since: since,
            open: swing(look, false, 0),
            ..base
        },
        // A day still to come has no records yet.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                ring: TODAY + 2,
                chosen: TODAY,
            },
            open: 1.0,
            opened: true,
            refused: true,
            ..base
        },
        ShellPartStateV1::Disabled => Shown {
            disabled: true,
            ..base
        },
        _ => base,
    }
}

fn day_words(n: i32) -> super::super::super::format::ShellText {
    let (y, m, d) = date_of(n);
    super::super::super::format::text(format_args!(
        "{y}-{m:02}-{d:02}（{}）",
        WEEKDAYS[weekday(n)]
    ))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let f = field_rect(&th, r);
    // The field: the chosen day, making way for a new one.
    popover::small_button(
        surface,
        f,
        "",
        widgets::ButtonLevel::Normal,
        s.field.0,
        s.field.1,
        !s.disabled,
    );
    let t = if s.chosen_since == REST {
        1.0
    } else {
        ease_out(progress(s.chosen_since, MOVE_MS))
    };
    let style = kit::digits(th.text(12, if s.disabled { th.ink_dim } else { th.ink }));
    let now = day_words(s.value.chosen);
    let was = s.chosen_was.map(day_words);
    let travel = super::super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    kit::text_swap(
        surface,
        kit::grown(f, -1),
        f.x + scaled(&th, 10),
        th.text_top(f.y + f.h / 2, 12),
        was.as_ref()
            .filter(|w| w.as_str() != now.as_str())
            .map(|w| (w.as_str(), style)),
        (now.as_str(), style),
        t,
        travel,
        th.card,
    );
    super::dropdown_menu::chevron(
        surface,
        (f.right() - scaled(&th, 13)) as f32,
        (f.y + f.h / 2) as f32,
        s.open,
        if s.disabled { th.ink_dim } else { th.ink_soft },
    );
    // What the day holds.
    let cy = f.bottom() + scaled(&th, 22);
    if s.disabled {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(cy, 12),
            th.text(12, th.ink_faint),
            "KLog2 の置き場が外れているので選べません",
            r.w,
        );
    } else {
        let count = kit::digits(th.text(13, th.ink));
        let x = r.x + scaled(&th, 4);
        let label_w = paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            "KLog2 の記録",
            scaled(&th, 120),
        );
        let digits_right = x + label_w + scaled(&th, 10) + kit::ticker_width(count, 5);
        let before = super::super::super::format::text(format_args!(
            "{}",
            records(s.chosen_was.unwrap_or(s.value.chosen))
        ));
        let after = super::super::super::format::text(format_args!("{}", records(s.value.chosen)));
        kit::ticker(
            surface,
            digits_right,
            th.text_top(cy, 13),
            count,
            before.as_str(),
            after.as_str(),
            5,
            (s.chosen_since != REST).then_some(s.chosen_since),
            TICKER_MS,
        );
        let _ = paint::text(
            surface,
            digits_right + scaled(&th, 4),
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            "件",
            scaled(&th, 30),
        );
    }
    let live = look.trying && s.opened;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(0), k(1), k(2), k(3), k(4), k(5), k(6)],
    );
    if s.open <= 0.0 {
        return;
    }
    let rect = sheet_rect(&th, r);
    let accent = look.live;
    let ground = th.card;
    float(surface, rect, Side::Below, s.open, None, |surface, at| {
        let cal = calendar_in(&th, at);
        let first = month_of(s.value.ring).0;
        let was_first = s.ring_was.map(|w| month_of(w).0).filter(|w| *w != first);
        let t = if s.moved_ms == REST {
            1.0
        } else {
            ease_out(progress(s.moved_ms, MOVE_MS))
        };
        draw_head(surface, cal, first, was_first, t);
        let chosen = s.value.chosen;
        let mark = |n: i32| DayLook {
            chosen: if n == chosen { 1.0 } else { 0.0 },
            end: true,
            band: 0.0,
        };
        // The months slide: the one left goes out to its side, the new one
        // comes in from the other.
        let days_clip = ShellRect {
            y: cal.y + scaled(&th, 40),
            h: cal.h - scaled(&th, 40),
            ..cal
        };
        popover::clipped(
            surface,
            kit::grown(days_clip, 2),
            |surface| match was_first {
                Some(old) if t < 1.0 => {
                    let sign = if old < first { 1 } else { -1 };
                    let shift = libm::roundf(cal.w as f32 * 0.5 * (1.0 - t)) as i32;
                    draw_days(
                        surface,
                        cal,
                        old,
                        -sign * (cal.w / 2 - shift),
                        1.0 - t,
                        ground,
                        accent,
                        mark,
                    );
                    draw_days(surface, cal, first, sign * shift, t, ground, accent, mark);
                }
                _ => {
                    draw_days(surface, cal, first, 0, 1.0, ground, accent, mark);
                    let slide = if s.moved_ms == REST {
                        1.0
                    } else {
                        ease_out(progress(s.moved_ms, TOUCH_MS))
                    };
                    draw_ring(
                        surface,
                        cal,
                        first,
                        s.ring_was,
                        s.value.ring,
                        slide,
                        if s.refused { th.attention } else { accent },
                    );
                }
            },
        );
        if s.refused {
            let (_, m, d) = date_of(s.value.ring);
            let words = super::super::super::format::text(format_args!(
                "{m} 月 {d} 日の記録はまだありません"
            ));
            let _ = paint::text(
                surface,
                at.x + scaled(&th, 12),
                th.text_top(at.bottom() - scaled(&th, 10), 11),
                th.text(11, th.attention),
                words.as_str(),
                at.w - scaled(&th, 24),
            );
        }
    });
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let done = kit::MARK_MS.max(MOVE_MS).max(ticker_ms(5));
    if look.trying {
        return swinging(look.spring, look.clock_ms)
            || (s.moved_ms != REST && s.moved_ms < MOVE_MS)
            || (s.chosen_since != REST && s.chosen_since < done);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0) || look.within(STEP_MS + MOVE_MS),
        ShellPartStateV1::Done => swing_moving(look, false, 0) || look.within(done),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = tried.state;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    if look.spring.to <= 0.0 {
        out.push(field_rect(th, r));
        return out;
    }
    for k in keys_at(th, r) {
        out.push(k);
    }
    out.push(outside(r));
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spring = tried.spring();
    if tried.spring_to <= 0 {
        let next = Value {
            ring: value.chosen,
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: 0,
                changed_ms: 0,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let ring_to = |to: i32| ShellPartsTryV1 {
        value: Value {
            ring: to.clamp(FIRST, LAST),
            ..value
        }
        .packed(),
        was: value.packed(),
        changed_ms: now_ms,
        state: ShellPartStateV1::Running,
        ..*tried
    };
    let shut = |state, next: Value| {
        ShellPartsTryV1 {
            value: next.packed(),
            was: value.packed(),
            state,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms))
    };
    Some(match control {
        0 => ring_to(value.ring - 1),
        1 => ring_to(value.ring + 1),
        2 => ring_to(value.ring - 7),
        3 => ring_to(value.ring + 7),
        4 => ring_to(TODAY),
        // A day still to come cannot be chosen: the calendar stays.
        5 if !has_records(value.ring) => ShellPartsTryV1 {
            state: ShellPartStateV1::Failed,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        },
        5 => shut(
            ShellPartStateV1::Done,
            Value {
                chosen: value.ring,
                ..value
            },
        ),
        6 | 7 => shut(ShellPartStateV1::Idle, value),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "date-picker",
    group: ShellPartGroupV1::Overlay,
    name: "日付を選ぶ",
    role: "記録を見る日を、欄の下に開く月の暦から選ぶ。記録のある日に点、今日に輪。キーの輪が日から日へ滑り、月の端を越えると月が横に入れ替わる。まだ来ていない日は選べない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_500,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};

//! date-range-picker（期間を選ぶ）: the days the records and the system
//! calls are counted over, from a calendar beside the ranges used most.
//! Enter fixes the first day where the keys are; the band then follows
//! the keys to the last day, and Enter again takes the range. A range
//! taken fills its band day after day from its first; the line that says
//! the range makes way for the new one. A range longer than the records
//! are kept is not taken, and the line says why.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::date_picker::{
    DayLook, FIRST, TODAY, calendar_size, date_of, day_of, draw_days, draw_head, draw_ring,
    month_of,
};
use super::popover::{self, draw_keys, key_rects};

/// The ranges used most: their names and how many days back from today.
const PRESETS: [(&str, i32); 3] = [("今日", 1), ("直近 7 日", 7), ("直近 30 日", 30)];

/// The longest range kept: KLog2 keeps a month of records.
const LONGEST: i32 = 31;

/// One day after another, the band fills this much later than the day
/// before.
const FILL_STEP_MS: u64 = super::super::super::motion::DAY_FILL_MS;

const KEYS: [&str; 5] = ["←", "→", "↑", "↓", "Enter"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 236))
}

fn calendar_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let (w, h) = calendar_size(th);
    ShellRect {
        x: r.right() - w - scaled(th, 4),
        y: r.y + scaled(th, 4),
        w,
        h,
    }
}

fn preset_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let w = widgets::button_width(th, "直近 30 日");
    let h = scaled(th, 26);
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 30) + at as i32 * (h + scaled(th, 6)),
        w,
        h,
    }
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 5] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the day the keys are on, the first day of the
/// range, and whether the last day still follows the keys; `was` keeps
/// where the keys were and the last day of the range taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    cursor: i32,
    start: i32,
    picking: bool,
}

impl Value {
    const fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self {
                cursor: TODAY,
                start: TODAY - 6,
                picking: false,
            };
        }
        Self {
            cursor: FIRST + (v & 0x7F) as i32,
            start: FIRST + ((v >> 7) & 0x7F) as i32,
            picking: v & 0x4000 != 0,
        }
    }

    const fn packed(self) -> u16 {
        0x8000
            | ((self.cursor - FIRST) as u16 & 0x7F)
            | (((self.start - FIRST) as u16 & 0x7F) << 7)
            | if self.picking { 0x4000 } else { 0 }
    }
}

/// `was`: where the keys were (bits 0..7) and the last day of the range
/// taken (bits 7..14), and whether it holds them (bit 14).
const fn was_of(cursor: i32, end: i32) -> u16 {
    0x4000 | ((cursor - FIRST) as u16 & 0x7F) | (((end - FIRST) as u16 & 0x7F) << 7)
}

struct Shown {
    value: Value,
    end: i32,
    cursor_was: Option<i32>,
    moved_ms: u64,
    /// How long ago the range was taken, for the band to fill.
    taken_ms: u64,
    before: Option<(i32, i32)>,
    refused: bool,
}

const STEP_MS: u64 = 220;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value);
        let held = look.was & 0x4000 != 0;
        let end = if value.picking {
            value.cursor
        } else if held {
            FIRST + ((look.was >> 7) & 0x7F) as i32
        } else {
            TODAY
        };
        let taken = look.state == ShellPartStateV1::Done;
        return Shown {
            value,
            end,
            cursor_was: held.then(|| FIRST + (look.was & 0x7F) as i32),
            moved_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            taken_ms: if taken && clock != 0 {
                look.since_ms
            } else {
                REST
            },
            before: None,
            refused: look.state == ShellPartStateV1::Failed,
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let week = Value {
        cursor: TODAY,
        start: TODAY - 6,
        picking: false,
    };
    let base = Shown {
        value: week,
        end: TODAY,
        cursor_was: None,
        moved_ms: REST,
        taken_ms: REST,
        before: None,
        refused: false,
    };
    match look.state {
        // The first day is fixed on the 2nd; the band follows the keys to
        // the 8th, a day a step.
        ShellPartStateV1::Running => {
            let start = day_of(2026, 12, 2);
            let steps = if since == REST {
                6
            } else {
                (since / STEP_MS).min(6) as i32
            };
            let cursor = start + steps;
            Shown {
                value: Value {
                    cursor,
                    start,
                    picking: true,
                },
                end: cursor,
                cursor_was: (steps > 0).then_some(cursor - 1),
                moved_ms: if since == REST || steps == 0 {
                    REST
                } else {
                    since - steps as u64 * STEP_MS
                },
                ..base
            }
        }
        // The last thirty days were taken: the band fills from the first.
        ShellPartStateV1::Done => Shown {
            value: Value {
                cursor: TODAY,
                start: TODAY - 29,
                picking: false,
            },
            taken_ms: since,
            before: Some((TODAY - 6, TODAY)),
            ..base
        },
        // From 1 November: longer than the records are kept.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                cursor: TODAY,
                start: day_of(2026, 11, 1),
                picking: true,
            },
            end: TODAY,
            refused: true,
            ..base
        },
        _ => base,
    }
}

fn range_words(a: i32, b: i32) -> super::super::super::format::ShellText {
    let (lo, hi) = (a.min(b), a.max(b));
    let (_, m1, d1) = date_of(lo);
    let (_, m2, d2) = date_of(hi);
    super::super::super::format::text(format_args!(
        "{m1} 月 {d1} 日から {m2} 月 {d2} 日（{} 日）",
        hi - lo + 1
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
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(r.y + scaled(&th, 14), 12),
        th.text(12, th.ink).semibold(),
        "数える期間",
        scaled(&th, 120),
    );
    let live = look.trying;
    for (at, (name, days)) in PRESETS.iter().enumerate() {
        let b = preset_rect(&th, r, at);
        let on = !s.value.picking && s.value.start == TODAY - days + 1 && s.end == TODAY;
        let (lit, pressed) = if live {
            popover::touched(look, at as u8)
        } else {
            (0.0, false)
        };
        if on {
            paint::fill_round_rect(surface, b, widgets::BUTTON_RADIUS, look.live, 40);
        }
        popover::small_button(
            surface,
            b,
            name,
            ButtonLevel::Quiet,
            lit.max(if on { 0.6 } else { 0.0 }),
            pressed,
            true,
        );
    }
    // The range, in words, making way when it changes.
    let words = range_words(s.value.start, s.end);
    let line_y = preset_rect(&th, r, 2).bottom() + scaled(&th, 20);
    let cal = calendar_rect(&th, r);
    let clip = ShellRect {
        x: r.x,
        y: line_y - scaled(&th, 12),
        w: cal.x - r.x - scaled(&th, 8),
        h: scaled(&th, 48),
    };
    let t = if s.taken_ms == REST {
        1.0
    } else {
        ease_out(progress(s.taken_ms, MOVE_MS))
    };
    let style = th.text(11, th.ink_soft);
    let mut lines = [""; 2];
    let n = kit::wrap(words.as_str(), style, clip.w - scaled(&th, 4), &mut lines);
    let before = s.before.map(|(a, b)| range_words(a, b));
    let mut old_lines = [""; 2];
    let old_n = before.as_ref().map_or(0, |b| {
        kit::wrap(b.as_str(), style, clip.w - scaled(&th, 4), &mut old_lines)
    });
    for k in 0..n.max(old_n) {
        let y = th.text_top(line_y + k as i32 * scaled(&th, 16), 11);
        kit::text_swap(
            surface,
            clip,
            r.x + scaled(&th, 4),
            y,
            (k < old_n && t < 1.0).then(|| (old_lines[k], style)),
            (if k < n { lines[k] } else { "" }, style),
            t,
            super::super::super::motion::SWAP_PX * th.font_scale as f32 / 100.0 * 0.7,
            look.ground,
        );
    }
    let note_y = line_y + scaled(&th, 40);
    if s.refused {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(note_y, 11),
            th.text(11, th.attention),
            "記録は 31 日分です",
            clip.w,
        );
    } else if s.value.picking {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(note_y, 11),
            th.text(11, th.ink_faint),
            "Enter で終わりの日",
            clip.w,
        );
    }
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(3), k(4), k(5), k(6), k(7)],
    );
    // The calendar of the month the keys are in.
    paint::fill_round_rect(
        surface,
        kit::grown(cal, 4),
        th.radius(),
        th.card,
        th.card_alpha,
    );
    let first = month_of(s.value.cursor).0;
    draw_head(surface, cal, first, None, 1.0);
    let (lo, hi) = (s.value.start.min(s.end), s.value.start.max(s.end));
    let accent = if s.refused { th.attention } else { look.live };
    let taken = s.taken_ms;
    let mark = |n: i32| {
        let inside = n >= lo && n <= hi;
        // Taken, the band fills day after day from its first.
        let fill = if !inside {
            0.0
        } else if taken == REST {
            1.0
        } else {
            let delay = (n - lo) as u64 * FILL_STEP_MS;
            ease_out(progress(taken.saturating_sub(delay), TOUCH_MS))
        };
        DayLook {
            chosen: if n == lo || n == hi { fill } else { 0.0 },
            end: true,
            band: fill,
        }
    };
    draw_days(surface, cal, first, 0, 1.0, th.card, accent, mark);
    let slide = if s.moved_ms == REST {
        1.0
    } else {
        ease_out(progress(s.moved_ms, TOUCH_MS))
    };
    draw_ring(
        surface,
        cal,
        first,
        s.cursor_was,
        s.value.cursor,
        slide,
        accent,
    );
}

fn fill_ms(s: &Shown) -> u64 {
    let days = (s.value.start - s.end).unsigned_abs() as u64 + 1;
    days * FILL_STEP_MS + TOUCH_MS
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let taken = s.taken_ms != REST && s.taken_ms < fill_ms(&s).max(MOVE_MS);
    let moved = s.moved_ms != REST && s.moved_ms < TOUCH_MS;
    if look.trying {
        return taken || moved;
    }
    match look.state {
        ShellPartStateV1::Running => look.within(6 * STEP_MS + TOUCH_MS),
        ShellPartStateV1::Done => taken,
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
    for at in 0..PRESETS.len() {
        out.push(preset_rect(th, r, at));
    }
    for k in keys_at(th, r) {
        out.push(k);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let held = tried.was & 0x4000 != 0;
    let end = if value.picking {
        value.cursor
    } else if held {
        FIRST + ((tried.was >> 7) & 0x7F) as i32
    } else {
        TODAY
    };
    let last = day_of(2026, 12, 31);
    let take = |start: i32, end: i32, cursor_was: i32| ShellPartsTryV1 {
        value: Value {
            cursor: end,
            start,
            picking: false,
        }
        .packed(),
        was: was_of(cursor_was, end),
        changed_ms: now_ms,
        state: ShellPartStateV1::Done,
        from: Some(ShellPartStateV1::Running),
        at_ms: now_ms,
        ..*tried
    };
    let move_to = |cursor: i32| {
        let cursor = cursor.clamp(FIRST, last);
        ShellPartsTryV1 {
            value: Value { cursor, ..value }.packed(),
            was: was_of(value.cursor, end),
            changed_ms: now_ms,
            state: if value.picking {
                ShellPartStateV1::Running
            } else {
                ShellPartStateV1::Idle
            },
            ..*tried
        }
    };
    Some(match control {
        0..=2 => {
            let days = PRESETS[usize::from(control)].1;
            take(TODAY - days + 1, TODAY, value.cursor)
        }
        3 => move_to(value.cursor - 1),
        4 => move_to(value.cursor + 1),
        5 => move_to(value.cursor - 7),
        6 => move_to(value.cursor + 7),
        7 if !value.picking => ShellPartsTryV1 {
            value: Value {
                start: value.cursor,
                picking: true,
                ..value
            }
            .packed(),
            was: was_of(value.cursor, value.cursor),
            state: ShellPartStateV1::Running,
            at_ms: now_ms,
            ..*tried
        },
        // The last day: taken when the range is not longer than kept.
        7 => {
            let days = (value.cursor - value.start).abs() + 1;
            if days > LONGEST {
                ShellPartsTryV1 {
                    state: ShellPartStateV1::Failed,
                    at_ms: now_ms,
                    ..*tried
                }
            } else {
                take(
                    value.start.min(value.cursor),
                    value.start.max(value.cursor),
                    value.cursor,
                )
            }
        }
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "date-range-picker",
    group: ShellPartGroupV1::Overlay,
    name: "期間を選ぶ",
    role: "記録やシステムコールの回数を数える期間を、よく使う期間か暦から選ぶ。Enter で始まりの日を決めると帯がキーに付いて伸び、もう一度 Enter で決まる。決まった帯は始まりの日から順に満ちる。記録より長い期間は受け付けない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_600,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};

//! time-picker（時刻を選ぶ）: the time a scheduled run starts at — here
//! the nightly self-improvement — on two wheels, the hours and the minutes
//! in steps of five, under the field. The wheel the keys are on is lit;
//! a step turns it and the numbers glide to their new places, round past
//! midnight. Chosen, the wheels go back and the field's digits roll to the
//! new time. A time that falls on another run is not taken.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::{chevron, opener_width};
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging, ticker_ms,
};

/// The times another run starts at: the generations are tidied at 02:00.
const TAKEN: (u16, u16) = (2, 0);

const KEYS: [&str; 6] = ["↑", "↓", "←", "→", "Enter", "Esc"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 244))
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = opener_width(th, "00:00");
    ShellRect {
        x: r.right() - w - scaled(th, 4),
        y: r.y + scaled(th, 6),
        w,
        h: scaled(th, 28),
    }
}

fn sheet_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    place(
        field_rect(th, r),
        (scaled(th, 176), scaled(th, 168)),
        r,
        Side::Below,
        Align::End,
        scaled(th, 6),
    )
    .0
}

/// The wheel of the hours (0) or the minutes (1) in the sheet.
fn wheel(th: &ShellThemeV1, s: ShellRect, at: usize) -> ShellRect {
    let w = scaled(th, 64);
    let gap = scaled(th, 12);
    let x0 = s.x + (s.w - w * 2 - gap) / 2;
    ShellRect {
        x: x0 + at as i32 * (w + gap),
        y: s.y + scaled(th, 26),
        w,
        h: s.h - scaled(th, 36),
    }
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 6] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// A time: the hour and the minutes' step of five.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Time {
    hour: u16,
    step: u16,
}

impl Time {
    const START: Self = Self { hour: 3, step: 6 };

    fn words(self) -> super::super::super::format::ShellText {
        super::super::super::format::text(format_args!("{:02}:{:02}", self.hour, self.step * 5))
    }
}

/// The sample's value: the time on the wheels, the wheel the keys are
/// on, the hour in use; `was` keeps the wheels' time before the last step
/// and the minutes in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    wheels: Time,
    column: usize,
    used: Time,
    was: Time,
}

impl Value {
    fn of(value: u16, was: u16) -> Self {
        if value & 0x8000 == 0 {
            return Self {
                wheels: Time::START,
                column: 0,
                used: Time::START,
                was: Time::START,
            };
        }
        Self {
            wheels: Time {
                hour: value & 31,
                step: (value >> 5) & 15,
            },
            column: usize::from((value >> 9) & 1),
            used: Time {
                hour: (value >> 10) & 31,
                step: (was >> 9) & 15,
            },
            was: Time {
                hour: was & 31,
                step: (was >> 5) & 15,
            },
        }
    }

    fn packed(self) -> (u16, u16) {
        (
            0x8000
                | self.wheels.hour
                | (self.wheels.step << 5)
                | ((self.column as u16) << 9)
                | (self.used.hour << 10),
            self.was.hour | (self.was.step << 5) | (self.used.step << 9),
        )
    }
}

struct Shown {
    value: Value,
    /// How long ago the wheels turned, and since the time in use changed.
    turned_ms: u64,
    used_since: u64,
    used_was: Option<Time>,
    open: f32,
    opened: bool,
    refused: bool,
    disabled: bool,
    field: (f32, bool),
}

const STEP_MS: u64 = 540;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let value = Value::of(look.value, look.was);
        let opened = look.spring.to > 0.0;
        let done = look.state == ShellPartStateV1::Done;
        return Shown {
            value,
            turned_ms: if clock == 0 || done {
                REST
            } else {
                look.value_since_ms
            },
            used_since: if done && clock != 0 {
                look.since_ms
            } else {
                REST
            },
            used_was: done.then_some(value.was),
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
        wheels: Time::START,
        column: 0,
        used: Time::START,
        was: Time::START,
    };
    let base = Shown {
        value: start,
        turned_ms: REST,
        used_since: REST,
        used_was: None,
        open: 0.0,
        opened: false,
        refused: false,
        disabled: false,
        field: (0.0, false),
    };
    let later = Time { hour: 4, step: 3 };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            field: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            field: (1.0, true),
            ..base
        },
        // Open; then the hours turn one step on.
        ShellPartStateV1::Running => {
            let turned = since == REST || since >= STEP_MS;
            Shown {
                value: Value {
                    wheels: if turned {
                        Time {
                            hour: 4,
                            ..Time::START
                        }
                    } else {
                        Time::START
                    },
                    ..start
                },
                turned_ms: if since == REST || !turned {
                    REST
                } else {
                    since - STEP_MS
                },
                open: swing(look, true, 0),
                opened: true,
                ..base
            }
        }
        // 04:15 was taken: the wheels go back and the digits roll.
        ShellPartStateV1::Done => Shown {
            value: Value {
                wheels: later,
                used: later,
                was: Time::START,
                column: 1,
            },
            used_since: since,
            used_was: Some(Time::START),
            open: swing(look, false, 0),
            ..base
        },
        // 02:00 falls on the tidying of the generations.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                wheels: Time {
                    hour: TAKEN.0,
                    step: TAKEN.1,
                },
                was: Time {
                    hour: TAKEN.0,
                    step: TAKEN.1,
                },
                ..start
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
    let cy = f.y + f.h / 2;
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(cy - scaled(&th, 7), 13),
        th.text(13, if s.disabled { th.ink_soft } else { th.ink }),
        "毎晩の自己改善",
        scaled(&th, 200),
    );
    let next = super::super::super::format::text(format_args!(
        "次は 12 月 9 日 {}",
        s.value.used.words().as_str()
    ));
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(cy + scaled(&th, 9), 11),
        th.text(11, th.ink_faint),
        if s.disabled {
            "止めてあります。始める前に本人の確認が要ります"
        } else {
            next.as_str()
        },
        f.x - r.x - scaled(&th, 8),
    );
    popover::small_button(
        surface,
        f,
        "",
        widgets::ButtonLevel::Normal,
        s.field.0,
        s.field.1,
        !s.disabled,
    );
    let style = kit::digits(th.text(13, if s.disabled { th.ink_dim } else { th.ink }));
    let digits = s.value.used.words();
    let before = s.used_was.unwrap_or(s.value.used).words();
    // The colon stands; the digits either side roll.
    let x = f.x + scaled(&th, 10);
    let colon_w = paint::measure(":", style);
    let two = kit::ticker_width(style, 2);
    let rolling = (s.used_since != REST).then_some(s.used_since);
    kit::ticker(
        surface,
        x + two,
        th.text_top(cy, 13),
        style,
        &before.as_str()[..2],
        &digits.as_str()[..2],
        2,
        rolling,
        TICKER_MS,
    );
    let _ = paint::text(
        surface,
        x + two,
        th.text_top(cy, 13),
        style,
        ":",
        colon_w + 1,
    );
    kit::ticker(
        surface,
        x + two * 2 + colon_w,
        th.text_top(cy, 13),
        style,
        &before.as_str()[3..],
        &digits.as_str()[3..],
        2,
        rolling,
        TICKER_MS,
    );
    chevron(
        surface,
        (f.right() - scaled(&th, 13)) as f32,
        cy as f32,
        s.open,
        if s.disabled { th.ink_dim } else { th.ink_soft },
    );
    if s.used_was.is_some() {
        let line_cy = f.bottom() + scaled(&th, 20);
        let mut moment = *look;
        moment.since_ms = s.used_since;
        let drawn = if s.used_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        let words =
            super::super::super::format::text(format_args!("毎晩 {} に始めます", digits.as_str()));
        popover::result_line(
            surface,
            ShellRect {
                x: r.x,
                y: line_cy - scaled(&th, 10),
                w: r.w,
                h: scaled(&th, 20),
            },
            r.x + scaled(&th, 4),
            line_cy,
            (words.as_str(), th.ink_soft),
            None,
            Some((kit::Mark::Check, drawn)),
            s.used_since,
            look.ground,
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
        &[k(0), k(1), k(2), k(3), k(4), k(5)],
    );
    if s.open <= 0.0 {
        return;
    }
    let rect = sheet_rect(&th, r);
    let accent = look.live;
    float(surface, rect, Side::Below, s.open, None, |surface, at| {
        for (col, title) in ["時", "分"].iter().enumerate() {
            let w = wheel(&th, at, col);
            let style = th.text(11, th.ink_faint);
            let tw = paint::measure(title, style);
            let _ = paint::text(
                surface,
                w.x + (w.w - tw) / 2,
                th.text_top(at.y + scaled(&th, 14), 11),
                style,
                title,
                tw + 1,
            );
            draw_wheel(surface, w, &s, col, accent);
        }
        if s.refused {
            let _ = paint::text(
                surface,
                at.x + scaled(&th, 10),
                th.text_top(at.bottom() - scaled(&th, 8), 11),
                th.text(11, th.attention),
                "02:00 は世代の整理と重なります",
                at.w - scaled(&th, 20),
            );
        }
    });
}

/// A wheel: the numbers round the one chosen, which stands in the lit
/// band; they glide to their places after a step, round the shortest way.
fn draw_wheel(
    surface: &mut Surface<'_>,
    w: ShellRect,
    s: &Shown,
    col: usize,
    accent: super::super::super::paint::Rgb,
) {
    let th = surface.th;
    let (count, now, was) = if col == 0 {
        (
            24i32,
            i32::from(s.value.wheels.hour),
            i32::from(s.value.was.hour),
        )
    } else {
        (
            12,
            i32::from(s.value.wheels.step),
            i32::from(s.value.was.step),
        )
    };
    // Where the wheel stands: from where it was, the short way round.
    let mut delta = (now - was).rem_euclid(count);
    if delta > count / 2 {
        delta -= count;
    }
    let t = if s.turned_ms == REST {
        1.0
    } else {
        ease_out(progress(s.turned_ms, MOVE_MS))
    };
    let at = now as f32 - delta as f32 * (1.0 - t);
    let row = scaled(&th, 22) as f32;
    let mid = (w.y + w.h / 2) as f32;
    let band = ShellRect {
        x: w.x,
        y: libm::roundf(mid - row / 2.0) as i32,
        w: w.w,
        h: row as i32,
    };
    let focused = s.value.column == col;
    if focused {
        widgets::chosen_row(surface, band, accent, Touch::Rest);
    } else {
        paint::fill_round_rect(surface, band, 6, th.line, 14);
    }
    popover::clipped(surface, w, |surface| {
        let base = libm::floorf(at) as i32;
        for k in -3..=3 {
            let n = base + k;
            let y = mid + (n as f32 - at) * row;
            let away = ((y - mid) / row).abs();
            let strength = (1.0 - away * 0.32).clamp(0.0, 1.0);
            if strength <= 0.0 {
                continue;
            }
            let v = n.rem_euclid(count);
            let label = super::super::super::format::text(format_args!(
                "{:02}",
                if col == 0 { v } else { v * 5 }
            ));
            let ink = if away < 0.5 { th.ink } else { th.ink_soft };
            let style = kit::digits(th.text(13, kit::faded(th.card, ink, strength)));
            let lw = paint::measure(label.as_str(), style);
            let _ = paint::text(
                surface,
                w.x + (w.w - lw) / 2,
                th.text_top(libm::roundf(y) as i32, 13),
                style,
                label.as_str(),
                lw + 1,
            );
        }
    });
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let done = kit::MARK_MS.max(MOVE_MS).max(ticker_ms(2));
    if look.trying {
        return swinging(look.spring, look.clock_ms)
            || (s.turned_ms != REST && s.turned_ms < MOVE_MS)
            || (s.used_since != REST && s.used_since < done);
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
    let value = Value::of(tried.value, tried.was);
    let spring = tried.spring();
    let with = |next: Value, tried: ShellPartsTryV1| {
        let (v, w) = next.packed();
        ShellPartsTryV1 {
            value: v,
            was: w,
            ..tried
        }
    };
    if tried.spring_to <= 0 {
        // The wheels open on the time in use.
        let next = Value {
            wheels: value.used,
            was: value.used,
            column: 0,
            ..value
        };
        return Some(
            with(next, tried.going(ShellPartStateV1::Running, now_ms))
                .with_spring(sent(spring, true, now_ms)),
        );
    }
    let turn = |by: i32| {
        let mut t = value.wheels;
        if value.column == 0 {
            t.hour = (i32::from(t.hour) + by).rem_euclid(24) as u16;
        } else {
            t.step = (i32::from(t.step) + by).rem_euclid(12) as u16;
        }
        with(
            Value {
                wheels: t,
                was: value.wheels,
                ..value
            },
            ShellPartsTryV1 {
                changed_ms: now_ms,
                state: ShellPartStateV1::Running,
                ..*tried
            },
        )
    };
    let shut = |state, next: Value| {
        with(
            next,
            ShellPartsTryV1 {
                state,
                from: Some(ShellPartStateV1::Running),
                at_ms: now_ms,
                ..*tried
            },
        )
        .with_spring(sent(spring, false, now_ms))
    };
    Some(match control {
        0 => turn(-1),
        1 => turn(1),
        2 | 3 => with(
            Value {
                column: 1 - value.column,
                was: value.wheels,
                ..value
            },
            *tried,
        ),
        4 if (value.wheels.hour, value.wheels.step) == TAKEN => ShellPartsTryV1 {
            state: ShellPartStateV1::Failed,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        },
        // Taken: the digits roll from the time in use before.
        4 => shut(
            ShellPartStateV1::Done,
            Value {
                used: value.wheels,
                was: value.used,
                ..value
            },
        ),
        5 | 6 => shut(
            ShellPartStateV1::Idle,
            Value {
                wheels: value.used,
                was: value.used,
                ..value
            },
        ),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "time-picker",
    group: ShellPartGroupV1::Overlay,
    name: "時刻を選ぶ",
    role: "予定の実行（毎晩の自己改善）の時刻を、時と 5 分刻みの分の二つの輪で選ぶ。キーの一段で輪が回り、数字が新しい位置へ滑る。決めると欄の数字が回る。ほかの実行と重なる時刻は受け付けない",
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

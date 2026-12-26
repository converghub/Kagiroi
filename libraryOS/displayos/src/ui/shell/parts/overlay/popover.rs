//! popover（小さな面）: a small surface that opens beside what it is about
//! — a setting's value, with the buttons that change it. It comes out of
//! its anchor on the spring and goes back into it the same way: closed on
//! its way open, it turns back from where it is. Without room on its side
//! it opens on the other one, and its arrow keeps pointing at the anchor.
//! The value it changes rolls to the new one, there and behind it.
//!
//! What the overlay group's floating parts share is the foundation's
//! (`../float.rs`); it is named here too, as the group's parts name it.

extern crate alloc;

use super::super::super::layout::ShellRect;
use super::super::super::motion::{TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Icon, Touch};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

#[allow(unused_imports)]
pub(in super::super) use super::super::float::*;

// ---- the sample: two settings and the surface that changes them -------------------

/// A setting of the sample: what it is called, the token it is kept as,
/// its first value, its step, how many steps and its unit.
struct Setting {
    name: &'static str,
    token: &'static str,
    first: u16,
    step: u16,
    steps: u16,
    unit: &'static str,
}

const SETTINGS: [Setting; 2] = [
    Setting {
        name: "文字の大きさ",
        token: "theme.font_scale",
        first: 80,
        step: 10,
        steps: 8,
        unit: "%",
    },
    Setting {
        name: "側列の幅",
        token: "layout.side_w",
        first: 240,
        step: 40,
        steps: 5,
        unit: "px",
    },
];

/// Where the settings stand as the sample starts: 100 % and 320 px.
const START_STEPS: [u16; 2] = [2, 2];

/// The sample's value: which setting the surface is open on, and each
/// setting's step. `was` keeps the value before the last change, for the
/// digits that roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    on: usize,
    steps: [u16; 2],
}

impl Value {
    const fn of(value: u16) -> Self {
        if value == 0 {
            return Self {
                on: 0,
                steps: START_STEPS,
            };
        }
        Self {
            on: (value & 1) as usize,
            steps: [(value >> 4) & 0xF, (value >> 8) & 0xF],
        }
    }

    /// Bit 15 tells a value that was set from the start's 0.
    const fn packed(self) -> u16 {
        0x8000 | self.on as u16 | (self.steps[0] << 4) | (self.steps[1] << 8)
    }

    fn shown(self, at: usize) -> u16 {
        let s = &SETTINGS[at];
        s.first + s.step * self.steps[at].min(s.steps - 1)
    }

    fn can_less(self) -> bool {
        self.steps[self.on] > 0
    }

    fn can_more(self) -> bool {
        self.steps[self.on] + 1 < SETTINGS[self.on].steps
    }
}

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 214))
}

/// The panel the settings stand in; the keys go under it.
fn panel(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

/// The line of setting `at` in the panel: the first at its top, the
/// second at its bottom, where there is no room under it.
fn row(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let p = panel(th, r);
    let h = scaled(th, 34);
    ShellRect {
        x: p.x + scaled(th, 12),
        y: if at == 0 {
            p.y + scaled(th, 30)
        } else {
            p.bottom() - scaled(th, 8) - h
        },
        w: p.w - scaled(th, 24),
        h,
    }
}

/// The button that opens the surface on setting `at`.
fn anchor(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let line = row(th, r, at);
    let w = widgets::button_width(th, "変える");
    let h = scaled(th, 24);
    ShellRect {
        x: line.right() - w,
        y: line.y + (line.h - h) / 2,
        w,
        h,
    }
}

/// Where the surface on setting `at` goes, and on which side: below its
/// button when there is room, above it when not.
fn surface_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> (ShellRect, Side) {
    place(
        anchor(th, r, at),
        (scaled(th, 200), scaled(th, 96)),
        kit::grown(r, -scaled(th, 2)),
        Side::Below,
        Align::End,
        scaled(th, 8),
    )
}

/// The surface's buttons: smaller, larger.
fn steppers(th: &ShellThemeV1, s: ShellRect) -> [ShellRect; 2] {
    let d = scaled(th, 26);
    let y = s.y + scaled(th, 32);
    [
        ShellRect {
            x: s.x + scaled(th, 12),
            y,
            w: d,
            h: d,
        },
        ShellRect {
            x: s.right() - scaled(th, 12) - d,
            y,
            w: d,
            h: d,
        },
    ]
}

/// The keys of the sample.
const KEYS: [&str; 1] = ["Esc"];

fn key_line(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.bottom() - scaled(th, 11)
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 1] {
    key_rects(th, r.x + scaled(th, 2), key_line(th, r), r.right(), KEYS)
}

/// The controls of the open surface, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Less,
    More,
    Esc,
    Outside,
}

const OPEN: [Open; 4] = [Open::Less, Open::More, Open::Esc, Open::Outside];

/// What the sample shows in `look`.
struct Shown {
    value: Value,
    was: Value,
    /// How far the surface is open.
    open: f32,
    /// It is open, or opening: not on its way shut.
    opened: bool,
    /// How long ago the value changed, for the digits; `REST` long ago.
    changed_ms: u64,
    /// The surface says it goes no further.
    limit: bool,
    disabled: bool,
}

fn shown(look: &PartLook) -> Shown {
    let base = Value::of(0);
    if look.trying {
        return Shown {
            value: Value::of(look.value),
            was: Value::of(look.was),
            open: open_at(look.spring, look.clock_ms),
            opened: look.spring.to > 0.0,
            changed_ms: if look.clock_ms == 0 {
                REST
            } else {
                look.value_since_ms
            },
            limit: false,
            disabled: false,
        };
    }
    let rest = |open: f32| Shown {
        value: base,
        was: base,
        open,
        opened: open > 0.0,
        changed_ms: REST,
        limit: false,
        disabled: look.state == ShellPartStateV1::Disabled,
    };
    match look.state {
        ShellPartStateV1::Running => rest(swing(look, true, 0)),
        // The value went one step up and was kept: the digits roll and the
        // surface goes back into its button.
        ShellPartStateV1::Done => Shown {
            value: Value {
                steps: [base.steps[0] + 1, base.steps[1]],
                ..base
            },
            was: base,
            open: swing(look, false, TICKER_MS / 2),
            opened: false,
            changed_ms: if look.clock_ms == 0 {
                REST
            } else {
                look.since_ms
            },
            limit: false,
            disabled: false,
        },
        // At the end of its steps it says so and stays open.
        ShellPartStateV1::Failed => {
            let top = Value {
                steps: [SETTINGS[0].steps - 1, base.steps[1]],
                ..base
            };
            Shown {
                value: top,
                was: top,
                limit: true,
                ..rest(1.0)
            }
        }
        _ => rest(0.0),
    }
}

/// The digits of a value.
fn value_text(v: u16) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{v}"))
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
    let p = panel(&th, r);
    widgets::card(surface, p);
    let head_cy = p.y + scaled(&th, 16);
    let _ = paint::text(
        surface,
        p.x + scaled(&th, 12),
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "表示",
        p.w / 3,
    );
    if s.disabled {
        let _ = paint::text(
            surface,
            p.x + scaled(&th, 48),
            th.text_top(head_cy, 11),
            th.text(11, th.ink_faint),
            "設定ファイルが読み取り専用です",
            p.w - scaled(&th, 60),
        );
    }
    let rolling = (s.changed_ms != REST).then_some(s.changed_ms);
    for (at, setting) in SETTINGS.iter().enumerate() {
        let line = row(&th, r, at);
        let cy = line.y + line.h / 2;
        let _ = paint::text(
            surface,
            line.x,
            th.text_top(cy, 13),
            th.text(13, if s.disabled { th.ink_soft } else { th.ink }),
            setting.name,
            line.w / 2,
        );
        let a = anchor(&th, r, at);
        let style = th.text(
            12,
            if s.disabled {
                th.ink_faint
            } else {
                th.ink_soft
            },
        );
        let unit_w = paint::measure(setting.unit, style);
        let right = a.x - scaled(&th, 12);
        let _ = paint::text(
            surface,
            right - unit_w,
            th.text_top(cy, 12),
            style,
            setting.unit,
            unit_w + 1,
        );
        kit::ticker(
            surface,
            right - unit_w - scaled(&th, 3),
            th.text_top(cy, 12),
            style,
            value_text(s.was.shown(at)).as_str(),
            value_text(s.value.shown(at)).as_str(),
            3,
            rolling,
            TICKER_MS,
        );
        // The first setting's button shows the pointer's touch of a
        // state's cell; the sample's show its own.
        let (lit, pressed) = if look.trying {
            if s.opened {
                (0.0, false)
            } else {
                touched(look, at as u8)
            }
        } else if at == 0 {
            match look.state {
                ShellPartStateV1::Hover => (look.out(0, TOUCH_MS), false),
                ShellPartStateV1::Pressed => (1.0, true),
                _ => (0.0, false),
            }
        } else {
            (0.0, false)
        };
        small_button(
            surface,
            a,
            "変える",
            ButtonLevel::Normal,
            lit,
            pressed,
            !s.disabled,
        );
    }
    let cy = key_line(&th, r);
    let esc = (look.trying && s.opened).then_some(2u8);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        cy,
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    if s.open <= 0.0 {
        return;
    }
    let on = s.value.on;
    let (rect, side) = surface_rect(&th, r, on);
    let a = anchor(&th, r, on);
    let tip = if side == Side::Below || side == Side::Above {
        a.x + a.w / 2
    } else {
        a.y + a.h / 2
    };
    float(surface, rect, side, s.open, Some(tip), |surface, at| {
        draw_surface(surface, at, look, &s, rolling);
    });
}

/// What the surface holds: the setting, its value between the buttons
/// that change it and the token it is kept as, or that it goes no
/// further.
fn draw_surface(
    surface: &mut Surface<'_>,
    at: ShellRect,
    look: &PartLook,
    s: &Shown,
    rolling: Option<u64>,
) {
    let th = surface.th;
    let on = s.value.on;
    let setting = &SETTINGS[on];
    let pad = scaled(&th, 12);
    let _ = paint::text(
        surface,
        at.x + pad,
        th.text_top(at.y + scaled(&th, 17), 12),
        th.text(12, th.ink).semibold(),
        setting.name,
        at.w - pad * 2,
    );
    let [less, more] = steppers(&th, at);
    for (b, icon, can, control) in [
        (less, Icon::Minus, s.value.can_less(), 0u8),
        (more, Icon::Plus, s.value.can_more(), 1u8),
    ] {
        let touch = if look.trying && can && s.opened {
            look.touch_of(control)
        } else {
            Touch::Rest
        };
        let ink = widgets::chip(surface, b, touch);
        widgets::icon(
            surface,
            icon,
            b.x + b.w / 2,
            b.y + b.h / 2 + i32::from(touch == Touch::Pressed),
            if can { ink } else { th.ink_dim },
        );
    }
    let style = th.text(15, th.ink);
    let unit = th.text(12, th.ink_soft);
    let cy = less.y + less.h / 2;
    let digits_w = kit::ticker_width(style, 3);
    let unit_w = paint::measure(setting.unit, unit);
    let x = at.x + (at.w - digits_w - unit_w - scaled(&th, 3)) / 2;
    kit::ticker(
        surface,
        x + digits_w,
        th.text_top(cy, 15),
        style,
        value_text(s.was.shown(on)).as_str(),
        value_text(s.value.shown(on)).as_str(),
        3,
        rolling,
        TICKER_MS,
    );
    let _ = paint::text(
        surface,
        x + digits_w + scaled(&th, 3),
        th.text_top(cy + 1, 12),
        unit,
        setting.unit,
        unit_w + 1,
    );
    let note_cy = at.bottom() - scaled(&th, 15);
    if s.limit {
        let _ = paint::text(
            surface,
            at.x + pad,
            th.text_top(note_cy, 11),
            th.text(11, th.attention),
            "これより大きくはできません",
            at.w - pad * 2,
        );
    } else {
        let _ = paint::text(
            surface,
            at.x + pad,
            th.text_top(note_cy, 11),
            kit::digits(th.text(11, th.ink_faint)),
            setting.token,
            at.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return swinging(look.spring, look.clock_ms) || look.value_within(ticker_ms(3));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0),
        ShellPartStateV1::Done => {
            swing_moving(look, false, TICKER_MS / 2) || look.within(ticker_ms(3))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = if tried.spring_to > 0 {
        ShellPartStateV1::Running
    } else {
        ShellPartStateV1::Idle
    };
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shown(look);
    if !look.trying || !s.opened {
        if !s.disabled {
            out.push(anchor(th, r, 0));
            out.push(anchor(th, r, 1));
        }
        return out;
    }
    let (rect, _) = surface_rect(th, r, s.value.on);
    let [less, more] = steppers(th, rect);
    let [esc] = keys_at(th, r);
    for control in OPEN {
        out.push(match control {
            Open::Less => less,
            Open::More => more,
            Open::Esc => esc,
            Open::Outside => outside(r),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = Value::of(tried.value);
    let spring = tried.spring();
    if tried.spring_to <= 0 {
        // Shut: open it on the setting pressed. The digits stay.
        let next = Value {
            on: usize::from(control).min(1),
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: next.packed(),
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    match OPEN.get(usize::from(control))? {
        Open::Esc | Open::Outside => Some(
            tried
                .going(ShellPartStateV1::Idle, now_ms)
                .with_spring(sent(spring, false, now_ms)),
        ),
        Open::Less if value.can_less() => {
            let mut next = value;
            next.steps[value.on] -= 1;
            Some(tried.valued(next.packed(), now_ms))
        }
        Open::More if value.can_more() => {
            let mut next = value;
            next.steps[value.on] += 1;
            Some(tried.valued(next.packed(), now_ms))
        }
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "popover",
    group: ShellPartGroupV1::Overlay,
    name: "小さな面",
    role: "設定の値のそばに開き、その場で値を変える。ボタンから出てきて、下に場所が無ければ上に開く。開く途中で閉じても、その位置から戻る",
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
    play_ms: 1_400,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};

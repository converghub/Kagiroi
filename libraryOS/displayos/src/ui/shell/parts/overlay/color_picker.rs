//! color-picker（色を選ぶ）: the value of one of the look's colors —
//! here the accent (`theme.accent`) — picked from the colors of the look
//! in four strengths. The ring the keys move slides from swatch to swatch;
//! beside the swatches, the one the ring is on is shown large with its
//! value and how well it stands out from a card. Chosen, the surface goes
//! back and the button's swatch turns to the new color. The faintest
//! strength is not taken as the accent, and the surface says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets;
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::dropdown_menu::chevron;
use super::popover::{
    self, Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing,
    swing_moving, swinging,
};

/// How well `a` stands out from `b`: the ratio of their light, 1.0 to 21.0
/// (the measure screens are read by).
pub(in super::super) fn contrast(a: Rgb, b: Rgb) -> f32 {
    let lum = |c: Rgb| {
        let ch = |v: u8| {
            let s = f32::from(v) / 255.0;
            if s <= 0.039_28 {
                s / 12.92
            } else {
                libm::powf((s + 0.055) / 1.055, 2.4)
            }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    };
    let (la, lb) = (lum(a), lum(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// A color that stands out from a card less than this is shown in the
/// color that asks for care.
const LEAST: f32 = 3.0;

/// The swatches: four colors of the look, each in four strengths over a
/// card.
const STRENGTHS: [f32; 4] = [0.4, 0.6, 0.8, 1.0];

fn swatch(th: &ShellThemeV1, at: usize) -> Rgb {
    let base = [th.brand, th.brand_low, th.ok, th.attention][(at / 4).min(3)];
    paint::mix(th.card, base, STRENGTHS[at % 4])
}

const COLOR_NAMES: [&str; 4] = ["brand", "brand_low", "ok", "attention"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 236))
}

fn trigger(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = scaled(th, 118);
    ShellRect {
        x: r.right() - w - scaled(th, 4),
        y: r.y + scaled(th, 6),
        w,
        h: scaled(th, 28),
    }
}

fn sheet_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    place(
        trigger(th, r),
        (scaled(th, 300), scaled(th, 150)),
        r,
        Side::Below,
        Align::End,
        scaled(th, 8),
    )
    .0
}

fn cell(th: &ShellThemeV1, s: ShellRect, at: usize) -> ShellRect {
    let d = scaled(th, 24);
    let gap = scaled(th, 6);
    ShellRect {
        x: s.x + scaled(th, 14) + (at % 4) as i32 * (d + gap),
        y: s.y + scaled(th, 14) + (at / 4) as i32 * (d + gap),
        w: d,
        h: d,
    }
}

const KEYS: [&str; 6] = ["↑", "↓", "←", "→", "Enter", "Esc"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 6] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// The sample's value: the swatch the ring is on, the one in use; `was`
/// keeps both as they were before the last change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    ring: usize,
    used: usize,
}

/// The accent as the sample starts: the brand at its full strength.
const START: usize = 3;

impl Value {
    const fn of(v: u16) -> Self {
        if v & 0x8000 == 0 {
            return Self {
                ring: START,
                used: START,
            };
        }
        Self {
            ring: (v & 15) as usize,
            used: ((v >> 4) & 15) as usize,
        }
    }

    const fn packed(self) -> u16 {
        0x8000 | self.ring as u16 | ((self.used as u16) << 4)
    }
}

struct Shown {
    value: Value,
    was: Value,
    /// How long ago the ring moved, and since the color in use changed.
    moved_ms: u64,
    used_since: u64,
    open: f32,
    opened: bool,
    refused: bool,
    disabled: bool,
    button: (f32, bool),
}

const STEP_MS: u64 = 620;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let opened = look.spring.to > 0.0;
        return Shown {
            value: Value::of(look.value),
            was: Value::of(look.was),
            moved_ms: if clock == 0 {
                REST
            } else {
                look.value_since_ms
            },
            used_since: if look.state == ShellPartStateV1::Done && clock != 0 {
                look.since_ms
            } else {
                REST
            },
            open: open_at(look.spring, clock),
            opened,
            refused: look.state == ShellPartStateV1::Failed,
            disabled: false,
            button: if opened {
                (0.0, false)
            } else {
                popover::touched(look, 0)
            },
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let start = Value {
        ring: START,
        used: START,
    };
    let base = Shown {
        value: start,
        was: start,
        moved_ms: REST,
        used_since: REST,
        open: 0.0,
        opened: false,
        refused: false,
        disabled: false,
        button: (0.0, false),
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            button: (look.out(0, TOUCH_MS), false),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            button: (1.0, true),
            ..base
        },
        // Open, then the ring goes down to the next color.
        ShellPartStateV1::Running => {
            let moved = since == REST || since >= STEP_MS;
            Shown {
                value: Value {
                    ring: if moved { START + 4 } else { START },
                    used: START,
                },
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
        // The second color was taken: the surface goes back, the swatch
        // turns.
        ShellPartStateV1::Done => Shown {
            value: Value {
                ring: START + 4,
                used: START + 4,
            },
            was: start,
            used_since: since,
            open: swing(look, false, 0),
            ..base
        },
        // The faintest strength does not stand out from a card.
        ShellPartStateV1::Failed => Shown {
            value: Value {
                ring: 8,
                used: START,
            },
            was: Value {
                ring: 8,
                used: START,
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

/// The hex digits of a color, as a theme file writes it.
fn hex(c: Rgb) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let t = trigger(&th, r);
    let cy = t.y + t.h / 2;
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(cy - scaled(&th, 7), 13),
        th.text(13, if s.disabled { th.ink_soft } else { th.ink }),
        "強調の色",
        scaled(&th, 160),
    );
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(cy + scaled(&th, 9), 11),
        kit::digits(th.text(11, th.ink_faint)),
        if s.disabled {
            "theme.accent = auto"
        } else {
            "theme.accent"
        },
        scaled(&th, 160),
    );
    // The button: the color in use, turning to a new one.
    popover::small_button(
        surface,
        t,
        "",
        widgets::ButtonLevel::Normal,
        s.button.0,
        s.button.1,
        !s.disabled,
    );
    let turn = if s.used_since == REST {
        1.0
    } else {
        ease_out(progress(s.used_since, MOVE_MS))
    };
    let now_color = swatch(&th, s.value.used);
    let color = paint::mix(swatch(&th, s.was.used), now_color, turn);
    let chip = ShellRect {
        x: t.x + scaled(&th, 8),
        y: cy - scaled(&th, 8),
        w: scaled(&th, 16),
        h: scaled(&th, 16),
    };
    if s.disabled {
        paint::stroke_round_rect(surface, chip, scaled(&th, 4), th.ink_faint, 160);
    } else {
        paint::fill_round_rect(surface, chip, scaled(&th, 4), color, 255);
    }
    let value = hex(now_color);
    let _ = paint::text(
        surface,
        chip.right() + scaled(&th, 8),
        th.text_top(cy, 12),
        kit::digits(th.text(12, if s.disabled { th.ink_dim } else { th.ink_soft })),
        if s.disabled { "auto" } else { value.as_str() },
        scaled(&th, 70),
    );
    chevron(
        surface,
        (t.right() - scaled(&th, 14)) as f32,
        cy as f32,
        s.open,
        if s.disabled { th.ink_dim } else { th.ink_soft },
    );
    // What came of it, under the setting.
    let line_cy = t.bottom() + scaled(&th, 18);
    if s.disabled {
        let _ = paint::text(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(line_cy, 11),
            th.text(11, th.ink_faint),
            "光に合わせる設定なので、ここでは選べません",
            r.w,
        );
    } else if look.state == ShellPartStateV1::Done && !s.opened {
        let mut moment = *look;
        moment.since_ms = s.used_since;
        let drawn = if s.used_since == REST {
            1.0
        } else {
            kit::mark_drawn(&moment)
        };
        let words = super::super::super::format::text(format_args!(
            "theme.accent を {} にしました",
            hex(now_color).as_str()
        ));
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
        draw_sheet(surface, at, &s, accent);
    });
}

fn draw_sheet(surface: &mut Surface<'_>, at: ShellRect, s: &Shown, accent: Rgb) {
    let th = surface.th;
    for k in 0..16 {
        let c = cell(&th, at, k);
        paint::fill_round_rect(surface, c, scaled(&th, 5), swatch(&th, k), 255);
        if k == s.value.used {
            // The color in use has a small mark.
            paint::fill_circle(
                surface,
                (c.x + c.w / 2) as f32,
                (c.y + c.h / 2) as f32,
                2.0,
                th.card,
                255,
            );
        }
    }
    // The ring, sliding from where it was.
    let t = if s.moved_ms == REST {
        1.0
    } else {
        ease_out(progress(s.moved_ms, TOUCH_MS))
    };
    let from = cell(&th, at, s.was.ring);
    let to = cell(&th, at, s.value.ring);
    let ring = super::hover_card::between(from, to, t);
    paint::stroke_round_rect(
        surface,
        kit::grown(ring, 3),
        scaled(&th, 7),
        if s.refused { th.attention } else { accent },
        255,
    );
    // The color the ring is on, large, with its value and how it stands
    // out.
    let color = swatch(&th, s.value.ring);
    let px = at.x + scaled(&th, 14) + 4 * scaled(&th, 30) + scaled(&th, 12);
    let big = ShellRect {
        x: px,
        y: at.y + scaled(&th, 14),
        w: at.right() - scaled(&th, 14) - px,
        h: scaled(&th, 40),
    };
    paint::fill_round_rect(surface, big, scaled(&th, 6), color, 255);
    let name = COLOR_NAMES[s.value.ring / 4];
    let pct = (STRENGTHS[s.value.ring % 4] * 100.0) as u32;
    let line1 = super::super::super::format::text(format_args!("{} {pct}%", name));
    let _ = paint::text(
        surface,
        px,
        th.text_top(big.bottom() + scaled(&th, 12), 11),
        kit::digits(th.text(11, th.ink_soft)),
        line1.as_str(),
        big.w,
    );
    let _ = paint::text(
        surface,
        px,
        th.text_top(big.bottom() + scaled(&th, 27), 12),
        kit::digits(th.text(12, th.ink)),
        hex(color).as_str(),
        big.w,
    );
    let ratio = contrast(color, th.card);
    let enough = ratio >= LEAST;
    let words = super::super::super::format::text(format_args!(
        "地との差 {}.{} : 1",
        ratio as u32,
        ((ratio * 10.0) as u32) % 10
    ));
    let _ = paint::text(
        surface,
        px,
        th.text_top(big.bottom() + scaled(&th, 42), 11),
        th.text(11, if enough { th.ink_faint } else { th.attention }),
        words.as_str(),
        big.w,
    );
    if s.refused {
        let _ = paint::text(
            surface,
            at.x + scaled(&th, 14),
            th.text_top(at.bottom() - scaled(&th, 12), 11),
            th.text(11, th.attention),
            "薄い色は強調に使えません。濃いものを選んでください",
            at.w - scaled(&th, 28),
        );
    }
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let done = kit::MARK_MS.max(MOVE_MS);
    if look.trying {
        return swinging(look.spring, look.clock_ms)
            || (s.moved_ms != REST && s.moved_ms < TOUCH_MS)
            || (s.used_since != REST && s.used_since < done);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => swing_moving(look, true, 0) || look.within(STEP_MS + TOUCH_MS),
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
        out.push(trigger(th, r));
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
            ring: value.used,
            ..value
        };
        return Some(
            ShellPartsTryV1 {
                value: next.packed(),
                was: next.packed(),
                changed_ms: 0,
                ..tried.going(ShellPartStateV1::Running, now_ms)
            }
            .with_spring(sent(spring, true, now_ms)),
        );
    }
    let ring = value.ring;
    let step = |to: usize| ShellPartsTryV1 {
        value: Value { ring: to, ..value }.packed(),
        was: value.packed(),
        changed_ms: now_ms,
        state: ShellPartStateV1::Running,
        ..*tried
    };
    Some(match control {
        0 => step(if ring >= 4 { ring - 4 } else { ring + 12 }),
        1 => step((ring + 4) % 16),
        2 => step(ring - ring % 4 + (ring % 4 + 3) % 4),
        3 => step(ring - ring % 4 + (ring % 4 + 1) % 4),
        // The faintest strength is not taken as the accent: the surface
        // stays and says why.
        4 if ring % 4 == 0 => ShellPartsTryV1 {
            state: ShellPartStateV1::Failed,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        },
        4 => {
            let next = Value {
                used: ring,
                ..value
            };
            ShellPartsTryV1 {
                value: next.packed(),
                was: value.packed(),
                state: ShellPartStateV1::Done,
                from: Some(ShellPartStateV1::Running),
                at_ms: now_ms,
                ..*tried
            }
            .with_spring(sent(spring, false, now_ms))
        }
        5 | 6 => ShellPartsTryV1 {
            state: ShellPartStateV1::Idle,
            from: Some(ShellPartStateV1::Running),
            at_ms: now_ms,
            ..*tried
        }
        .with_spring(sent(spring, false, now_ms)),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "color-picker",
    group: ShellPartGroupV1::Overlay,
    name: "色を選ぶ",
    role: "テーマの色の値（theme.accent など）を、今の見た目の色と強さの並びから選ぶ。キーで輪が色から色へ滑り、その色の値と地との差を示す。薄すぎる色は受け付けず、理由を示す",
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

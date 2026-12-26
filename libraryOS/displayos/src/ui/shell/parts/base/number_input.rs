//! number-input（数の入力）: a number in a range, typed or stepped with
//! the buttons at its ends, as the size of the shell's text. A step rolls
//! the digits to the new value, the rightmost first. A value out of the
//! range is not taken: it shows in the attention color, then rolls back to
//! the nearest end while the line under it says the range.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Icon, Touch};
use super::super::field::{self, Frame, Tone};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// Columns the digits roll in.
const COLS: usize = 4;

/// How a number field shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Number<'a> {
    /// What it says now, what it said before and how long ago that changed
    /// (`None`: long ago).
    pub now: &'a str,
    pub before: &'a str,
    pub since_ms: Option<u64>,
    pub unit: &'a str,
    /// The digits in the attention color: a value that is not taken.
    pub wrong: bool,
    /// The buttons that step down and up: lit, held, and usable.
    pub down: (f32, bool, bool),
    pub up: (f32, bool, bool),
}

/// The side of a step button.
fn step_side(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

/// The step buttons of a field in `r`: down at its left end, up at its
/// right end.
pub(in super::super) fn steps(th: &ShellThemeV1, r: ShellRect) -> (ShellRect, ShellRect) {
    let s = step_side(th);
    let inset = (r.h - s) / 2;
    (
        ShellRect {
            x: r.x + inset,
            y: r.y + inset,
            w: s,
            h: s,
        },
        ShellRect {
            x: r.right() - inset - s,
            y: r.y + inset,
            w: s,
            h: s,
        },
    )
}

/// A number field in `r`, its box as `frame` says.
pub(in super::super) fn draw_number(
    surface: &mut Surface<'_>,
    r: ShellRect,
    frame: Frame,
    n: &Number<'_>,
    accent: Rgb,
) {
    let th = surface.th;
    field::draw_frame(surface, r, frame, accent);
    let (down, up) = steps(&th, r);
    for (b, (lit, held, usable), icon) in [(down, n.down, Icon::Minus), (up, n.up, Icon::Plus)] {
        let ink = if frame.dim || !usable {
            th.ink_dim
        } else {
            let (ink, _, _) = widgets::tool_button(
                surface,
                b,
                if held {
                    Touch::Pressed
                } else if lit > 0.0 {
                    Touch::Hover
                } else {
                    Touch::Rest
                },
                None,
            );
            ink
        };
        widgets::icon(
            surface,
            icon,
            b.x + b.w / 2,
            b.y + b.h / 2 + i32::from(held),
            ink,
        );
    }
    let style = th.text(
        field::PX,
        if frame.dim {
            th.ink_dim
        } else if n.wrong {
            th.attention
        } else {
            th.ink
        },
    );
    let unit_style = th.text(11, th.ink_faint);
    let unit_w = paint::measure(n.unit, unit_style);
    let digits_w = kit::ticker_width(style, COLS);
    let gap = scaled(&th, 4);
    let total = digits_w + gap + unit_w;
    let right = r.x + (r.w + total) / 2 - gap - unit_w;
    let cy = r.y + r.h / 2;
    let top = th.text_top(cy, field::PX);
    let clip = ShellRect {
        x: down.right(),
        y: r.y + 1,
        w: up.x - down.right(),
        h: r.h - 2,
    };
    kit::inside(surface, clip, |surface, at| {
        let (dx, dy) = (at.x - clip.x, at.y - clip.y);
        kit::ticker(
            surface,
            right + dx,
            top + dy,
            style,
            n.before,
            n.now,
            COLS,
            n.since_ms,
            TICKER_MS,
        );
    });
    let _ = kit::text_in(
        surface,
        clip,
        right + gap,
        th.text_top(cy, 11),
        unit_style,
        n.unit,
    );
}

/// How long digits that changed take to roll, the rightmost first.
pub(in super::super) const ROLL_MS: u64 =
    super::super::super::motion::STAGGER_MS * (COLS as u64 - 1) + TICKER_MS;

// ---- the sample: the size of the shell's text ----------------------------------------

/// The range of `theme.font_scale`, and its step here.
const MIN: u16 = 85;
const MAX: u16 = 120;
const STEP: u16 = 5;
const AT_START: u16 = 100;

fn field_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 150)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 252), field::height(th) + scaled(th, 30))
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 4),
        w: field_w(th),
        h: field::height(th),
    }
}

fn number_text(n: u16) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{n}"))
}

/// The line beside and under the field: what it is, and the range or why
/// a value was not taken.
fn notes(
    surface: &mut Surface<'_>,
    r: ShellRect,
    field: ShellRect,
    under: (&str, Rgb, f32),
    ground: Rgb,
) {
    let th = surface.th;
    let x = field.right() + scaled(&th, 10);
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(field.y + field.h / 2, 12),
        th.text(12, th.ink_soft),
        "文字の大きさ",
    );
    let (words, color, strength) = under;
    let _ = kit::text_in(
        surface,
        r,
        field.x + scaled(&th, 2),
        field.bottom() + scaled(&th, 8),
        th.text(11, kit::faded(ground, color, strength)),
        words,
    );
}

const RANGE: &str = "85〜120 %。5 ずつ";
const OUT: &str = "85〜120 % の間で入れてください";

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let field = field_rect(&th, r);
    let (now, before) = match state {
        ShellPartStateV1::Done => (105, 100),
        // Typed 130: not taken, it rolls back to the top of the range.
        ShellPartStateV1::Failed => (MAX, 130),
        _ => (AT_START, AT_START),
    };
    let (now_s, before_s) = (number_text(now), number_text(before));
    let rolled = match state {
        ShellPartStateV1::Failed => since.map(|t| t.saturating_sub(SHOW_MS)),
        _ => since,
    };
    let wrong = state == ShellPartStateV1::Failed && since.is_some_and(|t| t < SHOW_MS);
    let frame = match state {
        ShellPartStateV1::Hover => Frame {
            lit: kit::eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Pressed => Frame {
            focus: 1.0,
            ..Frame::REST
        },
        ShellPartStateV1::Failed => Frame {
            focus: 1.0,
            tone: Tone::Wrong(1.0 - kit::eased(since, SHOW_MS + TICKER_MS, SHOW_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Disabled => Frame {
            dim: true,
            ..Frame::REST
        },
        _ => Frame::REST,
    };
    let up_lit = match state {
        ShellPartStateV1::Hover => kit::eased(since, 0, TOUCH_MS),
        ShellPartStateV1::Pressed => 1.0,
        _ => 0.0,
    };
    draw_number(
        surface,
        field,
        frame,
        &Number {
            now: now_s.as_str(),
            before: before_s.as_str(),
            since_ms: if state == ShellPartStateV1::Done || state == ShellPartStateV1::Failed {
                rolled
            } else {
                None
            },
            unit: "%",
            wrong,
            down: (0.0, false, true),
            up: (up_lit, state == ShellPartStateV1::Pressed, true),
        },
        look.live,
    );
    let under = match state {
        ShellPartStateV1::Failed => (OUT, th.attention, kit::eased(since, 0, SHOW_MS)),
        ShellPartStateV1::Disabled => ("テーマが文字の大きさを決めています", th.ink_faint, 1.0),
        _ => (RANGE, th.ink_faint, 1.0),
    };
    notes(surface, r, field, under, look.ground);
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(ROLL_MS.max(SHOW_MS * 2));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(ROLL_MS),
        ShellPartStateV1::Failed => look.within((SHOW_MS + ROLL_MS).max(SHOW_MS * 2 + TICKER_MS)),
        _ => false,
    }
}

// ---- the sample to try: step down and up ----------------------------------------------

/// The value the sample holds: where it stands in the range, in steps from
/// its start (`AT_START`) kept so that the start is 0, and a step past an
/// end that was not taken.
const REFUSED: u16 = 0x100;

fn value_of(n: u16, refused: bool) -> u16 {
    let steps = (n - MIN) / STEP;
    let start = (AT_START - MIN) / STEP;
    // Kept as steps from the start, offset so the start is 0.
    let v = (steps + 0x10 - start) % 0x10;
    v | if refused { REFUSED } else { 0 }
}

fn decode(value: u16) -> u16 {
    let v = value & 0xFF;
    let start = (AT_START - MIN) / STEP;
    let steps = (v + start) % 0x10;
    (MIN + steps * STEP).min(MAX)
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let field = field_rect(&th, r);
    let since = look.value_since();
    let (now, was) = (decode(look.value), decode(look.was));
    let refused = look.value & REFUSED != 0;
    let (now_s, was_s) = (number_text(now), number_text(was));
    let touch = |c: u8| look.touch_of(c);
    let fresh_refusal = refused && since.is_some();
    draw_number(
        surface,
        field,
        Frame {
            focus: 1.0,
            tone: if fresh_refusal {
                Tone::Wrong(1.0 - kit::eased(since, SHOW_MS, SHOW_MS))
            } else {
                Tone::Plain
            },
            ..Frame::REST
        },
        &Number {
            now: now_s.as_str(),
            before: was_s.as_str(),
            since_ms: since.filter(|_| now != was),
            unit: "%",
            wrong: false,
            down: (
                widgets::touch_amount(touch(0), None, false),
                touch(0) == Touch::Pressed,
                now > MIN,
            ),
            up: (
                widgets::touch_amount(touch(1), None, false),
                touch(1) == Touch::Pressed,
                now < MAX,
            ),
        },
        look.live,
    );
    let under = if refused {
        (
            if now >= MAX {
                "120 % より大きくはできません"
            } else {
                "85 % より小さくはできません"
            },
            th.attention,
            if fresh_refusal {
                kit::eased(since, 0, TOUCH_MS)
            } else {
                1.0
            },
        )
    } else {
        (RANGE, th.ink_faint, 1.0)
    };
    notes(surface, r, field, under, look.ground);
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let (down, up) = steps(th, field_rect(th, r));
        out.push(down);
        out.push(up);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let n = decode(tried.value);
    let next = match control {
        0 if n > MIN => value_of(n - STEP, false),
        0 => value_of(n, true),
        1 if n < MAX => value_of(n + STEP, false),
        1 => value_of(n, true),
        _ => return None,
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "number-input",
    group: ShellPartGroupV1::Base,
    name: "数の入力",
    role: "文字の大きさや側列の幅のように、範囲のある数を打つか上下で変える",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS * 2 + TICKER_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

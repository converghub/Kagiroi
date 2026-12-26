//! checkbox（選ぶ印）: one thing switched on or off in a list of them, as
//! the panels of the side column. Checked, the box fills with the accent
//! from its middle and the check is drawn stroke by stroke; unchecked, the
//! check goes back the way it came and the fill closes. A box over several
//! that are not all alike shows a dash.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// What a box says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Tick {
    Off,
    /// Some of what it stands over are on.
    Some,
    On,
}

impl Tick {
    const fn filled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// How a box shows at one moment: what it says now, what it said before
/// and how long ago that changed (`None`: long ago), the pointer and
/// whether it can be used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Look {
    pub now: Tick,
    pub before: Tick,
    pub since_ms: Option<u64>,
    pub lit: f32,
    pub pressed: bool,
    pub dim: bool,
}

/// The side of a box.
pub(in super::super) fn side(th: &ShellThemeV1) -> i32 {
    scaled(th, 16)
}

/// How long a change of a box takes: the fill, then the mark drawn stroke
/// by stroke, which waits for half the fill when the box was empty.
pub(in super::super) const CHANGE_MS: u64 = kit::MARK_MS + TOUCH_MS / 2;

fn eased(since: Option<u64>, delay: u64, length: u64) -> f32 {
    match since {
        None => 1.0,
        Some(t) => match t.checked_sub(delay) {
            Some(t) => ease_out(progress(t, length)),
            None => 0.0,
        },
    }
}

/// How far the check of a box that was just checked is drawn: as the
/// marks of the shell land (`kit::mark_drawn`).
fn drawn(since: Option<u64>) -> f32 {
    use super::super::super::motion::{STROKE_DELAY_MS, STROKE_MS, ease_spring};
    match since {
        None => 1.0,
        Some(t) => match t.checked_sub(STROKE_DELAY_MS) {
            Some(t) => ease_spring(progress(t, STROKE_MS)).clamp(0.0, 1.0),
            None => 0.0,
        },
    }
}

/// A box with its top left at (`x`, `y`).
pub(in super::super) fn draw_box(surface: &mut Surface<'_>, x: i32, y: i32, b: Look, accent: Rgb) {
    let th = surface.th;
    let s = side(&th);
    let mut r = ShellRect { x, y, w: s, h: s };
    if b.pressed {
        r = kit::grown(r, -1);
    }
    let radius = scaled(&th, 4);
    let color = if b.dim { th.ink_dim } else { accent };
    // How full the box is: the fill grows from the middle when it fills
    // and closes after the check has gone when it empties.
    let full = match (b.before.filled(), b.now.filled()) {
        (false, true) => eased(b.since_ms, 0, TOUCH_MS),
        (true, false) => 1.0 - eased(b.since_ms, TOUCH_MS / 2, TOUCH_MS),
        (_, now) => f32::from(u8::from(now)),
    };
    let outline = if b.dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_faint, th.ink, b.lit)
    };
    paint::stroke_round_rect(surface, r, radius, outline, (150.0 + 105.0 * b.lit) as u8);
    if b.lit > 0.0 && !b.dim {
        paint::fill_round_rect(
            surface,
            r,
            radius,
            th.line,
            (f32::from(Touch::Hover.wash()) * b.lit) as u8,
        );
    }
    if full > 0.0 {
        let inset = libm::roundf(s as f32 / 2.0 * (1.0 - full.min(1.0))) as i32;
        let fill = kit::grown(r, -inset);
        paint::fill_round_rect(surface, fill, radius, color, (255.0 * full.min(1.0)) as u8);
    }
    // The marks: the one that comes is drawn, the one that goes is taken
    // back the way it came.
    let ink = th.card;
    let mark = |surface: &mut Surface<'_>, tick: Tick, fraction: f32| {
        if fraction <= 0.0 {
            return;
        }
        match tick {
            Tick::On => kit::mark(
                surface,
                r.x as f32,
                r.y as f32,
                r.w as f32,
                kit::Mark::Check,
                fraction,
                ink,
            ),
            Tick::Some => {
                let unit = r.w as f32 / 16.0;
                let (x0, x1) = (r.x as f32 + 4.5 * unit, r.x as f32 + 11.5 * unit);
                let cy = r.y as f32 + r.h as f32 / 2.0;
                paint::line(
                    surface,
                    (x0, cy),
                    (x0 + (x1 - x0) * fraction.min(1.0), cy),
                    (2.0 * unit).max(1.2),
                    ink,
                    255,
                );
            }
            Tick::Off => {}
        }
    };
    if b.before != b.now && b.since_ms.is_some() {
        mark(surface, b.before, 1.0 - eased(b.since_ms, 0, TOUCH_MS));
        let coming = if b.before.filled() {
            drawn(b.since_ms)
        } else {
            drawn(b.since_ms.map(|t| t.saturating_sub(TOUCH_MS / 2)))
        };
        mark(surface, b.now, coming);
    } else {
        mark(surface, b.now, 1.0);
    }
}

/// A row: its box, its words and a note at its right end, the wash of the
/// pointer over the whole of it.
pub(in super::super) fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    b: Look,
    words: &str,
    note: &str,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    if b.lit > 0.0 && !b.dim {
        paint::fill_round_rect(
            surface,
            r,
            scaled(&th, 6),
            th.line,
            (f32::from(Touch::Hover.wash()) / 2.0 * b.lit) as u8,
        );
    }
    let s = side(&th);
    let pad = scaled(&th, 8);
    let cy = r.y + r.h / 2;
    draw_box(surface, r.x + pad, cy - s / 2, b, accent);
    let x = r.x + pad + s + scaled(&th, 10);
    let note_style = th.text(11, if b.dim { th.ink_dim } else { th.ink_faint });
    let note_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(cy, 11),
        note_style,
        note,
        (r.w / 2).max(0),
    );
    let ink = if b.dim {
        th.ink_dim
    } else if b.now == Tick::Off {
        kit::faded(ground, th.ink, 0.86)
    } else {
        th.ink
    };
    let _ = kit::text_in(
        surface,
        ShellRect {
            w: (r.right() - pad - note_w - scaled(&th, 8) - r.x).max(0),
            ..r
        },
        x,
        th.text_top(cy, 13),
        th.text(13, ink),
        words,
    );
}

// ---- the sample ------------------------------------------------------------------

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 40))
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now()).then_some(look.since_ms);
    let b = match state {
        ShellPartStateV1::Hover => Look {
            now: Tick::Off,
            before: Tick::Off,
            since_ms: None,
            lit: look.out(0, TOUCH_MS),
            pressed: false,
            dim: false,
        },
        ShellPartStateV1::Pressed => Look {
            now: Tick::Off,
            before: Tick::Off,
            since_ms: None,
            lit: 1.0,
            pressed: true,
            dim: false,
        },
        ShellPartStateV1::Done => Look {
            now: Tick::On,
            before: Tick::Off,
            since_ms: since,
            lit: 0.0,
            pressed: false,
            dim: false,
        },
        _ => Look {
            now: Tick::Off,
            before: Tick::Off,
            since_ms: None,
            lit: 0.0,
            pressed: false,
            dim: state == ShellPartStateV1::Disabled,
        },
    };
    let note = if state == ShellPartStateV1::Disabled {
        "側列を隠している間は選べません"
    } else {
        "側列のパネル"
    };
    let h = row_h(&th);
    draw_row(
        surface,
        ShellRect {
            y: r.y + (r.h - h) / 2,
            h,
            ..r
        },
        b,
        "窓",
        note,
        look.live,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(CHANGE_MS),
        _ => false,
    }
}

// ---- the sample to try: the panels of the side column ---------------------------------

/// The panels, each a row, under the row that stands for all of them.
const PANELS: [(&str, &str); 4] = [
    ("フレーム", "描画と入力の遅れ"),
    ("サービス", "動いているもの"),
    ("貸し出し", "資格の期限"),
    ("窓", "開いている窓"),
];

/// Which panels are shown as the sample starts: all of them. A bit of the
/// sample's value is a panel switched from that.
const ALL: u16 = 0b1111;

fn shown(value: u16, at: usize) -> bool {
    (value ^ ALL) >> at & 1 == 1
}

fn tick_of_all(value: u16) -> Tick {
    match (0..PANELS.len()).filter(|at| shown(value, *at)).count() {
        0 => Tick::Off,
        n if n == PANELS.len() => Tick::On,
        _ => Tick::Some,
    }
}

fn tick(value: u16, at: usize) -> Tick {
    if shown(value, at) {
        Tick::On
    } else {
        Tick::Off
    }
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 300),
        row_h(th) * (PANELS.len() as i32 + 1) + scaled(th, 8),
    )
}

/// The rows of the sample to try: the one for all, then each panel.
fn try_rows(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 5] {
    let h = row_h(th);
    core::array::from_fn(|at| ShellRect {
        x: r.x + if at == 0 { 0 } else { scaled(th, 18) },
        y: r.y + at as i32 * h + if at == 0 { 0 } else { scaled(th, 6) },
        w: r.w - if at == 0 { 0 } else { scaled(th, 18) },
        h,
    })
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let rows = try_rows(&th, r);
    let since = (look.value_since_ms != REST && look.clock_ms != 0).then_some(look.value_since_ms);
    for (at, row) in rows.iter().enumerate() {
        let touch = look.touch_of(at as u8);
        let (now, before) = if at == 0 {
            (tick_of_all(look.value), tick_of_all(look.was))
        } else {
            (tick(look.value, at - 1), tick(look.was, at - 1))
        };
        let b = Look {
            now,
            before,
            since_ms: since.filter(|_| now != before),
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            dim: false,
        };
        let (words, note) = if at == 0 {
            let count = (0..PANELS.len()).filter(|p| shown(look.value, *p)).count();
            (
                "側列のパネル",
                match count {
                    0 => "どれも出さない",
                    4 => "すべて出す",
                    1 => "1 つ出す",
                    2 => "2 つ出す",
                    _ => "3 つ出す",
                },
            )
        } else {
            PANELS[at - 1]
        };
        draw_row(surface, *row, b, words, note, look.live, look.ground);
    }
    // The line between the row for all and the panels.
    let y = rows[1].y - scaled(&th, 3);
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + scaled(&th, 8),
            y,
            w: r.w - scaled(&th, 16),
            h: 1,
        },
        th.line,
        th.line_alpha.max(24),
    );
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
        for row in try_rows(th, r) {
            out.push(row);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = match control {
        // The row for all: all on, unless all are on already.
        0 => {
            if tick_of_all(tried.value) == Tick::On {
                ALL
            } else {
                0
            }
        }
        1..=4 => tried.value ^ (1 << (control - 1)),
        _ => return None,
    };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "checkbox",
    group: ShellPartGroupV1::Base,
    name: "選ぶ印",
    role: "設定やパネルの出し入れで、一つずつ入・切を選ぶ。印は線で描かれていく",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

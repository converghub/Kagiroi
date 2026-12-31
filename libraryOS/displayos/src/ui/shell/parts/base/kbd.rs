//! kbd（キーの印）: a key as it is printed, in the small outlined cap of
//! `widgets::key_cap`, and the keys of a chord with `+` between them. While
//! the keys are down the caps sink and fill, one after another in the order
//! they are pressed, and come up again when let go: the sheet of keys can
//! show which of its rows a press just was.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, STAGGER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How high a cap is.
pub(in super::super) fn cap_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// How wide the cap of `label` is: as `widgets::key_cap`'s.
pub(in super::super) fn cap_w(th: &ShellThemeV1, label: &str) -> i32 {
    widgets::key_cap_width_in(th, label)
}

/// One cap with its left end at `x` and its middle at `cy`, `down` (0.0 to
/// 1.0) of the way pressed. Returns its width.
pub(in super::super) fn draw_cap(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    label: &str,
    down: f32,
    dim: bool,
    accent: Rgb,
) -> i32 {
    let th = surface.th;
    let w = cap_w(&th, label);
    let h = cap_h(&th);
    let down = down.clamp(0.0, 1.0);
    let sink = libm::roundf(down) as i32;
    let cap = ShellRect {
        x,
        y: cy - h / 2 + sink,
        w,
        h: h - sink,
    };
    let radius = scaled(&th, 4);
    // The edge under a cap that is up: it goes as the cap sinks onto it.
    if !dim && down < 1.0 {
        paint::fill_round_rect(
            surface,
            ShellRect {
                y: cy - h / 2 + 1,
                ..cap
            },
            radius,
            th.line,
            (30.0 * (1.0 - down)) as u8,
        );
    }
    let ground = if dim { 8.0 } else { 14.0 + 22.0 * down };
    paint::fill_round_rect(surface, cap, radius, th.line, ground as u8);
    if down > 0.0 && !dim {
        paint::fill_round_rect(surface, cap, radius, accent, (46.0 * down) as u8);
    }
    let edge = if dim { 24.0 } else { 44.0 + 60.0 * down };
    paint::stroke_round_rect(surface, cap, radius, th.line, edge as u8);
    let ink = if dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_soft, th.ink, down)
    };
    let style = th.text(11, ink);
    let _ = paint::text(
        surface,
        cap.x + 7,
        th.text_top(cap.y + cap.h / 2, 11),
        style,
        label,
        w - 8,
    );
    w
}

/// The keys of chords from `x` at the middle `cy`, `+` between the keys of
/// one and `/` between chords; key `n` of them all is `down(n)` of the way
/// pressed. Returns how wide they are.
pub(in super::super) fn draw_chords(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    chords: &[&[&str]],
    down: impl Fn(usize) -> f32,
    dim: bool,
    accent: Rgb,
) -> i32 {
    let th = surface.th;
    let joint = th.text(11, if dim { th.ink_dim } else { th.ink_faint });
    let mut at = x;
    let mut n = 0;
    for (c, chord) in chords.iter().enumerate() {
        if c > 0 {
            at += scaled(&th, 6);
            at += paint::text(
                surface,
                at,
                th.text_top(cy, 11),
                joint,
                "/",
                scaled(&th, 10),
            );
            at += scaled(&th, 6);
        }
        for (k, key) in chord.iter().enumerate() {
            if k > 0 {
                at += scaled(&th, 3);
                at += paint::text(
                    surface,
                    at,
                    th.text_top(cy, 11),
                    joint,
                    "+",
                    scaled(&th, 10),
                );
                at += scaled(&th, 3);
            }
            at += draw_cap(surface, at, cy, key, down(n), dim, accent);
            n += 1;
        }
    }
    at - x
}

/// How far key `n` of a chord pressed `since_ms` ago is down: each key goes
/// down `STAGGER_MS` after the one before it, and with `hold_ms` they come
/// up together that long after the last went down.
pub(in super::super) fn pressed(n: usize, since_ms: u64, hold_ms: Option<u64>) -> f32 {
    let start = STAGGER_MS * 2 * n as u64;
    let going = match since_ms.checked_sub(start) {
        Some(t) => ease_out(progress(t, TOUCH_MS)),
        None => 0.0,
    };
    match hold_ms {
        Some(hold) => match since_ms.checked_sub(hold) {
            Some(t) => going * (1.0 - ease_out(progress(t, TOUCH_MS))),
            None => going,
        },
        None => going,
    }
}

// ---- the sample ------------------------------------------------------------------

/// Rows of the shell's table of keys (`keys.rs`): the keys and what they do.
pub(in super::super) const ROWS: [(&[&[&str]], &str); 3] = [
    (&[&["Ctrl", "P"]], "探して実行"),
    (&[&["Alt", "Tab"]], "窓を切り替える"),
    (
        &[&["Ctrl", "Z"], &["Ctrl", "Shift", "Z"]],
        "取り消し・やり直し",
    ),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 28)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 236), scaled(th, 36))
}

/// One row: the keys at the left, what they do after them.
fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    row: usize,
    down: impl Fn(usize) -> f32,
    lit: f32,
    dim: bool,
    accent: Rgb,
) {
    let th = surface.th;
    if lit > 0.0 {
        paint::fill_round_rect(
            surface,
            r,
            scaled(&th, 6),
            th.line,
            (f32::from(Touch::Hover.wash()) * lit) as u8,
        );
    }
    let cy = r.y + r.h / 2;
    let (chords, what) = ROWS[row];
    let x = r.x + scaled(&th, 8);
    let keys_w = draw_chords(surface, x, cy, chords, &down, dim, accent);
    let ink = if dim {
        th.ink_dim
    } else {
        let any = (0..4).map(&down).fold(0.0f32, f32::max);
        paint::mix(th.ink_soft, th.ink, any)
    };
    let words_x = x + keys_w.max(scaled(&th, 96)) + scaled(&th, 12);
    let _ = kit::text_in(
        surface,
        r,
        words_x,
        th.text_top(cy, 12),
        th.text(12, ink),
        what,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let h = row_h(&th);
    let row = ShellRect {
        y: r.y + (r.h - h) / 2,
        h,
        ..r
    };
    let dim = look.state == ShellPartStateV1::Disabled;
    let since = look.since_ms;
    let state = look.state;
    draw_row(
        surface,
        row,
        0,
        |n| match state {
            ShellPartStateV1::Pressed if since == REST => 1.0,
            ShellPartStateV1::Pressed => pressed(n, since, None),
            _ => 0.0,
        },
        0.0,
        dim,
        look.live,
    );
}

/// How long the press of a chord takes to show: its keys down one after
/// another.
const DOWN_MS: u64 = STAGGER_MS * 2 + TOUCH_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value != 0 && look.value_within(PLAY_MS);
    }
    look.state == ShellPartStateV1::Pressed && look.within(DOWN_MS)
}

// ---- the sample to try: rows of the sheet of keys ------------------------------------

/// How long the keys of a row pressed stay down before they come up.
const HOLD_MS: u64 = DOWN_MS + SHOW_MS;
/// From the press to the keys up again.
const PLAY_MS: u64 = STAGGER_MS * 2 * 4 + HOLD_MS + TOUCH_MS;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 320),
        row_h(th) * ROWS.len() as i32 + scaled(th, 4),
    )
}

fn try_rows(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let h = row_h(th);
    core::array::from_fn(|at| ShellRect {
        x: r.x,
        y: r.y + scaled(th, 2) + at as i32 * h,
        w: r.w,
        h,
    })
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = (look.value_since_ms != REST && look.clock_ms != 0).then_some(look.value_since_ms);
    // The row pressed last, by its place from 1: its keys go down one after
    // another and come up together.
    let chord_keys = |row: usize| ROWS[row].0.iter().map(|c| c.len()).sum::<usize>();
    for (at, row) in try_rows(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8);
        let playing = usize::from(look.value) == at + 1;
        let hold = HOLD_MS + STAGGER_MS * 2 * chord_keys(at).saturating_sub(1) as u64;
        draw_row(
            surface,
            *row,
            at,
            |n| match since {
                Some(s) if playing => pressed(n, s, Some(hold)),
                _ => 0.0,
            },
            widgets::touch_amount(touch, None, false),
            false,
            look.live,
        );
    }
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
    (usize::from(control) < ROWS.len()).then(|| tried.valued(u16::from(control) + 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "kbd",
    group: ShellPartGroupV1::Base,
    name: "キーの印",
    role: "操作のキー（Ctrl+P など）を小さな枠で示す。押されたキーは押された順に沈み、離すと戻る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: PLAY_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! agent-checkpoints（世代の履歴）: the generations the system went
//! through — each a set of what is installed, made by an agent's change or
//! a person's — and the one in effect. Picking another moves the band that
//! marks the one in effect there on a spring: picked again on its way, it
//! carries on from where it is at the speed it has. A note says what was
//! done and that nothing restarted.
//!
//! Read for Kagiroi: an agent's checkpoints are the generations of the
//! package store, which can be gone back to.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::button::{self, Words};
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How long the note stays after a generation was picked.
const NOTE_MS: u64 = 2_600;

/// The sample's generations, newest first.
const GENS: [(u16, &str); 4] = [
    (43, "ripgrep を入れた"),
    (42, "displayos を 9c41e0 に替えた"),
    (41, "claude-code を更新した"),
    (40, "chromium を入れた"),
];

const PICK: Words<'static> = Words {
    ready: "この世代にする",
    working: "この世代にする",
    done: "この世代にする",
    failed: "この世代にする",
};

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    // The rows, and room under them for the note.
    (
        scaled(th, 372),
        row_h(th) * GENS.len() as i32 + scaled(th, 38),
    )
}

/// The button of row `at` in `r`.
fn pick_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let h = scaled(th, 24);
    let w = widgets::button_width(th, PICK.ready);
    let rh = row_h(th);
    ShellRect {
        x: r.right() - scaled(th, 8) - w,
        y: r.y + at as i32 * rh + (rh - h) / 2,
        w,
        h,
    }
}

/// Where the band stands, in rows from the top, and the row in effect.
fn band_at(look: &PartLook) -> (f32, usize) {
    // Drawn where it goes once it stays within a pixel of it: its last
    // swings would only flip a pixel there and back (`kit::spring_settled`).
    if look.trying {
        let (at, _) = look.spring_settled(ROW_PX);
        return (at, usize::from(look.value).min(GENS.len() - 1));
    }
    match look.state {
        // On its own the change goes from the newest to the third.
        ShellPartStateV1::Running => {
            let spring = Spring {
                from: 0.0,
                speed: 0.0,
                to: 2.0,
                at_ms: 0,
            };
            let at = if look.at_rest_now() {
                2.0
            } else {
                kit::spring_settled(&spring, look.since_ms, ROW_PX).0
            };
            (at, 2)
        }
        ShellPartStateV1::Done => (2.0, 2),
        _ => (0.0, 0),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let rh = row_h(&th);
    let (at, current) = band_at(look);
    // The band under the rows, at its place to a part of a pixel: its upper
    // and lower edge rows are as strong as the band covers them, so that it
    // glides and settles without stepping a pixel back and forth. Past the
    // first or the last row on its spring, it is cut at the edge.
    kit::inside(surface, r, |surface, r| {
        let top = r.y as f32 + at * rh as f32;
        let (first, last) = (
            libm::ceilf(top) as i32,
            libm::floorf(top + rh as f32) as i32,
        );
        let inner = ShellRect {
            x: r.x,
            y: first,
            w: r.w,
            h: last - first,
        };
        let radius = scaled(&th, 6);
        paint::fill_round_rect(surface, inner, radius, th.brand, 23);
        let bar = scaled(&th, 2);
        paint::fill_rect(
            surface,
            ShellRect {
                x: inner.x,
                y: inner.y + 1,
                w: bar,
                h: inner.h - 2,
            },
            th.brand,
        );
        // The rows the edges cross, as far as they are covered.
        let edges = [
            (first - 1, first as f32 - top),
            (last, top + rh as f32 - last as f32),
        ];
        for (y, cover) in edges {
            if cover > 0.0 {
                let row = ShellRect {
                    x: r.x + radius,
                    y,
                    w: r.w - radius * 2,
                    h: 1,
                };
                paint::blend_rect(surface, row, th.brand, (23.0 * cover) as u8);
            }
        }
    });
    let disabled = look.state == ShellPartStateV1::Disabled;
    for (row, (no, what)) in GENS.iter().enumerate() {
        let y = r.y + row as i32 * rh;
        let cy = y + rh / 2;
        let is_current = row == current;
        // Generations newer than the one in effect are not in effect.
        let strength = if row < current { 0.42 } else { 1.0 };
        let no_text = super::super::super::format::text(format_args!("{no}"));
        let no_style = kit::digits(th.text(
            12,
            kit::faded(
                look.ground,
                if is_current { th.brand } else { th.ink_faint },
                strength,
            ),
        ));
        let x = r.x + scaled(&th, 14);
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            no_style,
            no_text.as_str(),
            scaled(&th, 30),
        );
        let pick = pick_rect(&th, r, row);
        let text_x = x + scaled(&th, 34);
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(cy, 12),
            th.text(
                12,
                kit::faded(
                    look.ground,
                    if is_current { th.ink } else { th.ink_soft },
                    strength,
                ),
            ),
            what,
            pick.x - scaled(&th, 10) - text_x,
        );
        if !is_current {
            let mut one = *look;
            one.state = if disabled {
                ShellPartStateV1::Disabled
            } else if look.trying {
                ShellPartStateV1::Idle
            } else if look.state == ShellPartStateV1::Hover && row == 2 {
                ShellPartStateV1::Hover
            } else {
                ShellPartStateV1::Idle
            };
            button::draw_button(
                surface,
                pick,
                &one,
                ButtonLevel::Quiet,
                &PICK,
                0.0,
                control_of(current, row),
            );
        }
    }
    // The note rises from the lower edge: what is still below it is cut.
    kit::inside(surface, r, |surface, r| {
        draw_note(surface, r, look, current)
    });
}

/// Which control the button of `row` is when `current` is in effect: the
/// rows' buttons in order, without the one in effect.
fn control_of(current: usize, row: usize) -> u8 {
    (if row > current { row - 1 } else { row }) as u8
}

/// The note that says what was picked: it comes up on a spring, stays a
/// while and fades.
fn draw_note(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, current: usize) {
    let th = surface.th;
    let (since, shown) = if look.trying {
        (
            look.value_since_ms,
            look.value_since_ms != super::super::REST,
        )
    } else if look.state == ShellPartStateV1::Done {
        (look.since_ms, true)
    } else {
        (0, false)
    };
    if !shown || (look.trying && look.clock_ms == 0) {
        return;
    }
    let at_rest = since == super::super::REST;
    // Coming: a rise along the spring curve, and the strength eased out.
    let rise = if at_rest {
        1.0
    } else {
        super::super::super::motion::ease_spring(super::super::motion::progress(since, SHOW_MS))
    };
    let mut strength = if at_rest {
        1.0
    } else {
        super::super::super::motion::ease_out(super::super::motion::progress(since, MOVE_MS))
    };
    if look.trying && !at_rest && since > NOTE_MS {
        strength *= 1.0 - super::super::motion::progress(since - NOTE_MS, MOVE_MS);
    }
    if strength <= 0.0 {
        return;
    }
    let words = super::super::super::format::text(format_args!(
        "世代 {} にしました。再起動はしていません",
        GENS[current].0
    ));
    let style = th.text(12, kit::faded(note_ground(&th), th.ink, strength));
    let w = paint::measure(words.as_str(), style) + scaled(&th, 24);
    let h = scaled(&th, 28);
    let drop = libm::roundf(scaled(&th, 14) as f32 * (1.0 - rise)) as i32;
    let note = ShellRect {
        x: r.right() - scaled(&th, 8) - w,
        y: r.bottom() - h - scaled(&th, 2) + drop,
        w,
        h,
    };
    let ground = kit::faded(look.ground, note_ground(&th), strength);
    paint::fill_round_rect(surface, note, scaled(&th, 8), ground, 255);
    paint::stroke_round_rect(
        surface,
        note,
        scaled(&th, 8),
        th.line,
        (f32::from(th.line_alpha.max(40)) * strength) as u8,
    );
    let _ = paint::text(
        surface,
        note.x + scaled(&th, 12),
        th.text_top(note.y + h / 2, 12),
        style,
        words.as_str(),
        w,
    );
}

fn note_ground(th: &ShellThemeV1) -> Rgb {
    paint::mix(th.card, th.line, 0.05)
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let springing =
            look.clock_ms != 0 && look.clock_ms < kit::spring_rest_ms(&look.spring, ROW_PX);
        return springing || look.value_within(NOTE_MS + MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.within(1_200),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(MOVE_MS)),
        _ => false,
    }
}

/// The pixels a row is drawn as at the look's normal text size: the
/// spring moves in rows, and rests by the pixels they are drawn as.
const ROW_PX: f32 = 36.0;

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let (_, current) = band_at(look);
    for row in 0..GENS.len() {
        if row != current {
            out.push(pick_rect(th, r, row));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let current = usize::from(tried.value).min(GENS.len() - 1);
    let row = (0..GENS.len())
        .filter(|row| *row != current)
        .nth(usize::from(control))?;
    let spring = tried.spring().retarget(SPRING, row as f32, now_ms);
    Some(
        ShellPartsTryV1 {
            state: ShellPartStateV1::Running,
            ..*tried
        }
        .valued(row as u16, now_ms)
        .with_spring(spring),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-checkpoints",
    group: ShellPartGroupV1::Runs,
    name: "世代の履歴",
    role: "入っているものの組に番号を付けた「世代」を並べる。選ぶと今の世代を示す帯がばねで移り、再起動せずに戻せる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_600,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

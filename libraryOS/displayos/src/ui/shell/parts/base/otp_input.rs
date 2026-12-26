//! otp-input（確認の番号の入力）: the few digits shown on the other side
//! when the guest and the host are joined, typed one to a cell. A digit
//! shows a moment as it is typed, then gives way to a dot: the number is
//! not left on the screen. With all of them in, the number is checked while
//! a ring turns; then the cells take the color of what came of it one
//! after another, and a wrong number's dots are taken back from the end.
//!
//! Read for Kagiroi: not a sign-in code, but the number that confirms the
//! joining of the guest and the host.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::field::{self, Frame, Tone};
use super::super::motion::{progress, stagger};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// Cells of a number.
pub(in super::super) const CELLS: usize = 6;

/// What a cell holds at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Cell {
    Empty,
    /// A digit just typed, giving way to its dot `t` (0.0 to 1.0) of the way.
    Typed(char, f32),
    Dot,
}

fn cell_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn cell_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

fn cell_gap(th: &ShellThemeV1) -> i32 {
    scaled(th, 6)
}

/// How wide the cells are together.
pub(in super::super) fn cells_w(th: &ShellThemeV1) -> i32 {
    cell_w(th) * CELLS as i32 + cell_gap(th) * (CELLS as i32 - 1)
}

/// Cell `at` of a row starting at (`x`, `y`).
pub(in super::super) fn cell_rect(th: &ShellThemeV1, x: i32, y: i32, at: usize) -> ShellRect {
    ShellRect {
        x: x + at as i32 * (cell_w(th) + cell_gap(th)),
        y,
        w: cell_w(th),
        h: cell_h(th),
    }
}

/// One cell: its frame and what it holds, `strength` of the way in.
pub(in super::super) fn draw_cell(
    surface: &mut Surface<'_>,
    r: ShellRect,
    frame: Frame,
    cell: Cell,
    strength: f32,
    accent: Rgb,
) {
    let th = surface.th;
    field::draw_frame(surface, r, frame, accent);
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    let ink = if frame.dim { th.ink_dim } else { th.ink };
    let dot = |surface: &mut Surface<'_>, a: f32| {
        if a > 0.0 {
            paint::fill_circle(
                surface,
                cx as f32,
                cy as f32,
                scaled(&th, 4) as f32,
                kit::faded(th.card, ink, a),
                255,
            );
        }
    };
    match cell {
        Cell::Empty => {}
        Cell::Dot => dot(surface, strength),
        Cell::Typed(digit, t) => {
            let mut buf = [0u8; 4];
            let style = kit::digits(th.text(15, kit::faded(th.card, ink, (1.0 - t) * strength)));
            let s = digit.encode_utf8(&mut buf);
            let w = paint::measure(s, style);
            if t < 1.0 {
                let _ = kit::text_in(surface, r, cx - w / 2, th.text_top(cy, 15), style, s);
            }
            dot(surface, t * strength);
        }
    }
}

// ---- the sample: joining the guest and the host ----------------------------------------

const CODE: [char; CELLS] = ['4', '8', '2', '9', '1', '7'];
/// A number that is not the one shown: two digits swapped.
const WRONG: [char; CELLS] = ['4', '8', '2', '9', '7', '1'];

/// How long a typed digit shows before it gives way to its dot.
const SHOWN_MS: u64 = SHOW_MS;
/// How long the sample's number takes to be checked.
const CHECK_MS: u64 = 1_100;
/// How long the cells take to take the color of what came of it.
const LAND_MS: u64 = STAGGER_MS * (CELLS as u64 - 1) + SHOW_MS;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        cells_w(th) + scaled(th, 8),
        scaled(th, 18) + cell_h(th) + scaled(th, 30),
    )
}

fn row_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + scaled(th, 18)
}

/// The line above the cells.
fn heading(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    let _ = kit::text_in(
        surface,
        r,
        r.x + scaled(&th, 4),
        r.y,
        th.text(11, th.ink_soft),
        "ホストの画面に出た 6 桁の番号",
    );
}

/// The line under the cells: what is going on, with a ring while the
/// number is checked or the mark of what came of it.
fn status(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    color: Rgb,
    strength: f32,
    lead: Lead,
    ground: Rgb,
) {
    let th = surface.th;
    let y = row_y(&th, r) + cell_h(&th) + scaled(&th, 14);
    let mut x = r.x + scaled(&th, 4);
    let size = scaled(&th, 12);
    match lead {
        Lead::None => {}
        Lead::Ring(clock) => {
            kit::ring(
                surface,
                (x + size / 2) as f32,
                y as f32,
                size as f32 / 2.0 - 1.0,
                (size as f32 * 1.5 / 14.0).max(1.0),
                (th.line, th.line_alpha.saturating_mul(2).clamp(40, 90)),
                th.brand,
                clock,
                1.0,
            );
            x += size + scaled(&th, 8);
        }
        Lead::Mark(mark, drawn) => {
            x += field::draw_result(surface, x + size, y, mark, drawn);
        }
    }
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(y, 12),
        th.text(12, kit::faded(ground, color, strength)),
        words,
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lead {
    None,
    Ring(Option<u64>),
    Mark(kit::Mark, f32),
}

/// How the cells show: how many hold something, the last typed and since
/// when, the tone each takes, and the frames.
fn draw_cells(
    surface: &mut Surface<'_>,
    r: ShellRect,
    held: usize,
    typed_since: Option<u64>,
    tone: impl Fn(usize) -> Tone,
    leaving: impl Fn(usize) -> f32,
    focus_at: Option<usize>,
    lit: f32,
    dim: bool,
    digits: &[char; CELLS],
    accent: Rgb,
) {
    let th = surface.th;
    let y = row_y(&th, r);
    for at in 0..CELLS {
        let c = cell_rect(&th, r.x + scaled(&th, 4), y, at);
        let cell = if at >= held {
            Cell::Empty
        } else if at + 1 == held {
            match typed_since {
                Some(t) => Cell::Typed(
                    digits[at],
                    t.checked_sub(SHOWN_MS)
                        .map_or(0.0, |t| ease_out(progress(t, TOUCH_MS))),
                ),
                None => Cell::Dot,
            }
        } else {
            Cell::Dot
        };
        draw_cell(
            surface,
            c,
            Frame {
                lit,
                focus: if focus_at == Some(at) { 1.0 } else { 0.0 },
                tone: tone(at),
                dim,
                ..Frame::REST
            },
            cell,
            leaving(at),
            accent,
        );
        if focus_at == Some(at) && !dim {
            let lh = kit::line_h(kit::digits(th.text(15, th.ink)));
            paint::fill_rect(
                surface,
                ShellRect {
                    x: c.x + c.w / 2,
                    y: c.y + (c.h - lh) / 2,
                    w: 1,
                    h: lh,
                },
                accent,
            );
        }
    }
}

/// How far cell `at` has taken the color of what came of it, `since` after:
/// one after another from the first.
fn landed_cell(since: Option<u64>, at: usize) -> f32 {
    since.map_or(1.0, |t| {
        ease_out(stagger::stagger(t, at, STAGGER_MS, SHOW_MS))
    })
}

/// How much of a wrong number's dot `at` is left, `since` after: taken back
/// from the last.
fn left_of(since: Option<u64>, at: usize) -> f32 {
    since.map_or(0.0, |t| {
        1.0 - ease_out(stagger::stagger(t, CELLS - 1 - at, STAGGER_MS, MOVE_MS))
    })
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    heading(surface, r);
    let (held, focus_at) = match state {
        ShellPartStateV1::Pressed => (0, Some(0)),
        ShellPartStateV1::Running | ShellPartStateV1::Done => (CELLS, None),
        ShellPartStateV1::Failed => (CELLS, None),
        _ => (0, None),
    };
    let lit = match state {
        ShellPartStateV1::Hover => kit::eased(since, 0, TOUCH_MS),
        _ => 0.0,
    };
    draw_cells(
        surface,
        r,
        held,
        None,
        |at| match state {
            ShellPartStateV1::Done => Tone::Good(landed_cell(since, at)),
            ShellPartStateV1::Failed => Tone::Wrong(landed_cell(since, at)),
            _ => Tone::Plain,
        },
        |at| match state {
            ShellPartStateV1::Failed => left_of(since, at),
            _ => 1.0,
        },
        focus_at,
        lit,
        state == ShellPartStateV1::Disabled,
        &CODE,
        look.live,
    );
    let ground = look.ground;
    match state {
        ShellPartStateV1::Running => status(
            surface,
            r,
            "ホストと照らし合わせています",
            th.ink_soft,
            1.0,
            Lead::Ring((look.clock_ms != 0).then_some(look.clock_ms)),
            ground,
        ),
        ShellPartStateV1::Done => status(
            surface,
            r,
            "ホストと結びました",
            th.ink,
            kit::eased(since, STAGGER_MS * 2, SHOW_MS),
            Lead::Mark(kit::Mark::Check, kit::landed(since)),
            ground,
        ),
        ShellPartStateV1::Failed => status(
            surface,
            r,
            "番号が違います。あと 2 回試せます",
            th.attention,
            kit::eased(since, 0, SHOW_MS),
            Lead::Mark(kit::Mark::Cross, kit::landed(since)),
            ground,
        ),
        ShellPartStateV1::Disabled => status(
            surface,
            r,
            "期限切れです。ホストで出し直してください",
            th.ink_faint,
            1.0,
            Lead::None,
            ground,
        ),
        _ => status(
            surface,
            r,
            "打った番号は画面に残りません",
            th.ink_faint,
            1.0,
            Lead::None,
            ground,
        ),
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        // The ring turns while the number is checked.
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(LAND_MS.max(kit::MARK_MS).max(STAGGER_MS * 5 + MOVE_MS))
        }
        _ => look.trying && typing_within(look),
    }
}

/// True while the digit typed last still gives way to its dot.
fn typing_within(look: &PartLook) -> bool {
    look.value_within(SHOWN_MS + TOUCH_MS)
}

// ---- the sample to try: type, check, clear -------------------------------------------

/// The sample's value: how many digits are typed (three bits), and whether
/// they are the wrong number.
const TYPED: u16 = 7;
const WRONGLY: u16 = 8;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w.max(scaled(th, 280)), h + scaled(th, 32))
}

fn try_buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 2] {
    let h = scaled(th, 26);
    let y = r.bottom() - h - scaled(th, 2);
    let first = widgets::button_width(th, "違う番号を打つ");
    let second = widgets::button_width(th, "消す");
    [
        (
            ShellRect {
                x: r.x + scaled(th, 4),
                y,
                w: first,
                h,
            },
            "違う番号を打つ",
        ),
        (
            ShellRect {
                x: r.x + scaled(th, 4) + first + scaled(th, 6),
                y,
                w: second,
                h,
            },
            "消す",
        ),
    ]
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && (look.at_rest_now() || look.since_ms >= CHECK_MS)
    {
        look.state = if tried.value & WRONGLY != 0 {
            ShellPartStateV1::Failed
        } else {
            ShellPartStateV1::Done
        };
        look.from = Some(ShellPartStateV1::Running);
        if !look.at_rest_now() {
            look.since_ms -= CHECK_MS;
        }
    }
    look
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    heading(surface, r);
    let typed = usize::from(look.value & TYPED);
    let digits = if look.value & WRONGLY != 0 {
        &WRONG
    } else {
        &CODE
    };
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let typed_since =
        (look.value_since_ms != REST && look.clock_ms != 0 && look.state == ShellPartStateV1::Idle)
            .then_some(look.value_since_ms);
    let state = look.state;
    let touch = if state == ShellPartStateV1::Idle {
        look.touch_of(0)
    } else {
        Touch::Rest
    };
    draw_cells(
        surface,
        r,
        typed,
        typed_since,
        |at| match state {
            ShellPartStateV1::Done => Tone::Good(landed_cell(since, at)),
            ShellPartStateV1::Failed => Tone::Wrong(landed_cell(since, at)),
            _ => Tone::Plain,
        },
        |at| match state {
            ShellPartStateV1::Failed => left_of(since, at),
            _ => 1.0,
        },
        (state == ShellPartStateV1::Idle && typed < CELLS).then_some(typed),
        widgets::touch_amount(touch, None, false),
        false,
        digits,
        look.live,
    );
    let ground = look.ground;
    match state {
        ShellPartStateV1::Running => status(
            surface,
            r,
            "ホストと照らし合わせています",
            th.ink_soft,
            1.0,
            Lead::Ring((look.clock_ms != 0).then_some(look.clock_ms)),
            ground,
        ),
        ShellPartStateV1::Done => status(
            surface,
            r,
            "ホストと結びました",
            th.ink,
            kit::eased(since, STAGGER_MS * 2, SHOW_MS),
            Lead::Mark(kit::Mark::Check, kit::landed(since)),
            ground,
        ),
        ShellPartStateV1::Failed => status(
            surface,
            r,
            "番号が違います。消してから打ち直してください",
            th.attention,
            kit::eased(since, 0, SHOW_MS),
            Lead::Mark(kit::Mark::Cross, kit::landed(since)),
            ground,
        ),
        _ => status(
            surface,
            r,
            "升を押すと 1 字打ちます（見本）",
            th.ink_faint,
            1.0,
            Lead::None,
            ground,
        ),
    }
    for (at, (b, words)) in try_buttons(&th, r).iter().enumerate() {
        // Which control each button is now: in what came of it only
        // clearing is left; while it is checked, neither.
        let control = match state {
            ShellPartStateV1::Idle => Some(at as u8 + 1),
            ShellPartStateV1::Done | ShellPartStateV1::Failed if at == 1 => Some(0),
            _ => None,
        };
        match control {
            Some(control) => {
                let touch = look.touch_of(control);
                widgets::button(
                    surface,
                    *b,
                    words,
                    ButtonLevel::Normal,
                    widgets::touch_amount(touch, None, false),
                    touch == Touch::Pressed,
                );
            }
            None => kit::disabled_button(surface, *b, words),
        }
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
    if !look.trying {
        return out;
    }
    let [(wrong, _), (clear, _)] = try_buttons(th, r);
    match look.state {
        // While it is checked there is nothing to press.
        ShellPartStateV1::Running => {}
        // What came of it: only clearing goes on.
        ShellPartStateV1::Done | ShellPartStateV1::Failed => out.push(clear),
        _ => {
            let y = row_y(th, r);
            let first = cell_rect(th, r.x + scaled(th, 4), y, 0);
            out.push(ShellRect {
                w: cells_w(th),
                ..first
            });
            out.push(wrong);
            out.push(clear);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    if look.state == ShellPartStateV1::Running {
        return None;
    }
    let typed = tried.value & TYPED;
    let fresh = ShellPartsTryV1 {
        state: ShellPartStateV1::Idle,
        from: None,
        ..*tried
    };
    let clear = ShellPartsTryV1 {
        at_ms: now_ms,
        ..fresh.valued(0, now_ms)
    };
    Some(match (look.state, control) {
        // A digit typed; the sixth sends the number to be checked.
        (ShellPartStateV1::Idle, 0) if usize::from(typed) < CELLS => {
            let next = fresh.valued((tried.value & WRONGLY) | (typed + 1), now_ms);
            if usize::from(typed) + 1 == CELLS {
                next.going(ShellPartStateV1::Running, now_ms)
            } else {
                next
            }
        }
        // The wrong number, all at once, and checked.
        (ShellPartStateV1::Idle, 1) => fresh
            .valued(WRONGLY | CELLS as u16, now_ms)
            .going(ShellPartStateV1::Running, now_ms),
        // Cleared: ready for a number again.
        (ShellPartStateV1::Idle, 2) | (ShellPartStateV1::Done | ShellPartStateV1::Failed, 0) => {
            clear
        }
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "otp-input",
    group: ShellPartGroupV1::Base,
    name: "確認の番号の入力",
    role: "ゲストとホストを結ぶときに、画面に出た数桁の番号を打つ。打った番号は画面に残さない",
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
    play_ms: CHECK_MS + LAND_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

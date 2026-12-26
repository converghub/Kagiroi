//! rating（役に立ったかの印）: the person's own word on what came of a
//! suggestion or a self-improvement: it helped, or it did not. The answer
//! chosen fills with its color and its mark is drawn; the other steps back.
//! A line rises to say it went into the record of improvements, and the
//! answer can be taken back. One that could not be written goes back to
//! where it was, and the line says so.
//!
//! Read for Kagiroi: not a count of stars, but the person's judgement of a
//! result, kept with the record of the change.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// The answers, each with its mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Answer {
    Helped,
    DidNot,
}

impl Answer {
    pub(in super::super) const fn words(self) -> &'static str {
        match self {
            Self::Helped => "役に立った",
            Self::DidNot => "役に立たなかった",
        }
    }

    const fn mark(self) -> kit::Mark {
        match self {
            Self::Helped => kit::Mark::Check,
            Self::DidNot => kit::Mark::Cross,
        }
    }

    fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Helped => th.ok,
            Self::DidNot => th.ink_soft,
        }
    }
}

/// How an answer's button shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Pick {
    /// How far it is the answer given, 0.0 to 1.0, and how far its mark is
    /// drawn.
    pub chosen: f32,
    pub drawn: f32,
    /// How far it steps back because the other was given.
    pub back: f32,
    pub lit: f32,
    pub pressed: bool,
    pub dim: bool,
}

/// How wide the button of `answer` is.
pub(in super::super) fn pick_w(th: &ShellThemeV1, answer: Answer) -> i32 {
    widgets::button_width(th, answer.words()) + scaled(th, 18)
}

/// The button of `answer` in `r`.
pub(in super::super) fn draw_pick(
    surface: &mut Surface<'_>,
    r: ShellRect,
    answer: Answer,
    pick: Pick,
    ground: Rgb,
) {
    let th = surface.th;
    let radius = widgets::BUTTON_RADIUS;
    let color = if pick.dim {
        th.ink_dim
    } else {
        answer.color(&th)
    };
    let back = pick.back.clamp(0.0, 1.0);
    let chosen = pick.chosen.clamp(0.0, 1.0);
    let rest = f32::from(th.line_alpha.max(40)) * (1.0 - chosen);
    if rest > 0.0 {
        paint::stroke_round_rect(surface, r, radius, th.line, rest as u8);
    }
    if !pick.dim && pick.lit > 0.0 && chosen < 1.0 {
        let wash = if pick.pressed {
            Touch::Pressed.wash()
        } else {
            Touch::Hover.wash()
        };
        paint::fill_round_rect(
            surface,
            r,
            radius,
            th.line,
            (f32::from(wash) * pick.lit) as u8,
        );
    }
    if chosen > 0.0 {
        paint::fill_round_rect(surface, r, radius, color, (30.0 * chosen) as u8);
        paint::stroke_round_rect(surface, r, radius, color, (140.0 * chosen) as u8);
    }
    let ink = if pick.dim {
        th.ink_dim
    } else {
        let touched = paint::mix(th.ink_soft, th.ink, pick.lit.max(chosen));
        kit::faded(ground, touched, 1.0 - 0.45 * back)
    };
    let style = th.text(widgets::BUTTON_TEXT_PX, ink);
    let size = scaled(&th, 12);
    let gap = scaled(&th, 6);
    let w = size + gap + paint::measure(answer.words(), style);
    let x = r.x + (r.w - w) / 2;
    let cy = r.y + r.h / 2 + i32::from(pick.pressed);
    // The mark: faint until the answer is given, then drawn in its color.
    let faint = kit::faded(
        ground,
        if pick.dim { th.ink_dim } else { th.ink_faint },
        0.7 - 0.4 * back,
    );
    kit::mark(
        surface,
        x as f32,
        (cy - size / 2) as f32,
        size as f32,
        answer.mark(),
        1.0,
        faint,
    );
    if chosen > 0.0 && !pick.dim {
        kit::mark(
            surface,
            x as f32,
            (cy - size / 2) as f32,
            size as f32,
            answer.mark(),
            pick.drawn,
            color,
        );
    }
    let _ = kit::text_in(
        surface,
        r,
        x + size + gap,
        th.text_top(cy, widgets::BUTTON_TEXT_PX),
        style,
        answer.words(),
    );
}

// ---- the sample: what came of a change ------------------------------------------------

const ANSWERS: [Answer; 2] = [Answer::Helped, Answer::DidNot];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 330), scaled(th, 92))
}

fn picks(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let h = scaled(th, 28);
    let y = r.y + scaled(th, 30);
    let mut x = r.x + scaled(th, 4);
    core::array::from_fn(|at| {
        let w = pick_w(th, ANSWERS[at]);
        let b = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
        b
    })
}

/// The line about the change, above the answers.
fn heading(surface: &mut Surface<'_>, r: ShellRect, dim: bool) {
    let th = surface.th;
    let x = r.x + scaled(&th, 4);
    let w = kit::text_in(
        surface,
        r,
        x,
        r.y + scaled(&th, 2),
        th.text(13, if dim { th.ink_soft } else { th.ink })
            .semibold(),
        "accept4 の空回りを止めた",
    );
    let _ = kit::text_in(
        surface,
        r,
        x + w + scaled(&th, 8),
        r.y + scaled(&th, 4),
        kit::digits(th.text(11, th.ink_faint)),
        "世代 43",
    );
}

/// The line under the answers, risen into place `strength` of the way.
fn note(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    color: Rgb,
    strength: f32,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let rise = RISE_PX * th.font_scale as f32 / 100.0 * (1.0 - strength);
    let y = r.y + scaled(&th, 68) + libm::roundf(rise) as i32;
    let _ = kit::text_in(
        surface,
        r,
        r.x + scaled(&th, 4),
        y,
        th.text(11, kit::faded(ground, color, strength)),
        words,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let dim = state == ShellPartStateV1::Disabled;
    heading(surface, r, dim);
    for (at, b) in picks(&th, r).iter().enumerate() {
        let mut pick = Pick {
            chosen: 0.0,
            drawn: 0.0,
            back: 0.0,
            lit: 0.0,
            pressed: false,
            dim,
        };
        match (state, at) {
            (ShellPartStateV1::Hover, 0) => pick.lit = kit::eased(since, 0, TOUCH_MS),
            (ShellPartStateV1::Pressed, 0) => {
                pick.lit = 1.0;
                pick.pressed = true;
            }
            (ShellPartStateV1::Done, 0) => {
                pick.chosen = kit::eased(since, 0, TOUCH_MS);
                pick.drawn = kit::landed(since);
            }
            (ShellPartStateV1::Done, _) => pick.back = kit::eased(since, 0, MOVE_MS),
            // Not written: it was given, and goes back.
            (ShellPartStateV1::Failed, 0) => {
                pick.chosen = 1.0 - kit::eased(since, MOVE_MS, MOVE_MS);
                pick.drawn = pick.chosen;
            }
            _ => {}
        }
        draw_pick(surface, *b, ANSWERS[at], pick, look.ground);
    }
    match state {
        ShellPartStateV1::Done => note(
            surface,
            r,
            "改善の記録に残しました。取り消せます",
            th.ink_soft,
            kit::eased(since, TOUCH_MS, SHOW_MS),
            look.ground,
        ),
        ShellPartStateV1::Failed => note(
            surface,
            r,
            "記録に書けませんでした。もう一度押してください",
            th.attention,
            kit::eased(since, MOVE_MS, SHOW_MS),
            look.ground,
        ),
        ShellPartStateV1::Disabled => note(
            surface,
            r,
            "複製した VM の試験が終わるまで付けられません",
            th.ink_faint,
            1.0,
            look.ground,
        ),
        _ => note(
            surface,
            r,
            "付けた印は改善の記録に入ります",
            th.ink_faint,
            1.0,
            look.ground,
        ),
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(TOUCH_MS + SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within((TOUCH_MS + SHOW_MS).max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(MOVE_MS + SHOW_MS),
        _ => false,
    }
}

// ---- the sample to try: answer, change it, take it back ---------------------------------

/// The sample's value: no answer, or the answer given, from 1.
fn given(value: u16) -> Option<usize> {
    match value {
        1 => Some(0),
        2 => Some(1),
        _ => None,
    }
}

fn take_back(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let p = picks(th, r);
    let w = widgets::button_width(th, "取り消す");
    ShellRect {
        x: p[1].right() + scaled(th, 6),
        w,
        ..p[1]
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (now, was) = (given(look.value), given(look.was));
    heading(surface, r, false);
    for (at, b) in picks(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8);
        let t = kit::eased(since, 0, TOUCH_MS);
        let chosen = match (was == Some(at), now == Some(at)) {
            (false, true) => t,
            (true, false) => 1.0 - t,
            (_, on) => f32::from(u8::from(on)),
        };
        let back_now = now.is_some_and(|k| k != at);
        let back_was = was.is_some_and(|k| k != at);
        let back = match (back_was, back_now) {
            (false, true) => kit::eased(since, 0, MOVE_MS),
            (true, false) => 1.0 - kit::eased(since, 0, MOVE_MS),
            (_, on) => f32::from(u8::from(on)),
        };
        draw_pick(
            surface,
            *b,
            ANSWERS[at],
            Pick {
                chosen,
                drawn: if now == Some(at) && was != now {
                    kit::landed(since)
                } else {
                    chosen
                },
                back,
                lit: widgets::touch_amount(touch, None, false),
                pressed: touch == Touch::Pressed,
                dim: false,
            },
            look.ground,
        );
    }
    if now.is_some() {
        let b = take_back(&th, r);
        let touch = look.touch_of(2);
        widgets::button(
            surface,
            b,
            "取り消す",
            ButtonLevel::Quiet,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
    }
    let fresh = since.is_some() && now != was;
    let strength = if fresh {
        kit::eased(since, TOUCH_MS, SHOW_MS)
    } else {
        1.0
    };
    let (words, color) = match now {
        Some(0) => ("「役に立った」を改善の記録に残しました", th.ink_soft),
        Some(_) => ("「役に立たなかった」を改善の記録に残しました", th.ink_soft),
        None if was.is_some() => ("取り消しました。記録からも外しました", th.ink_faint),
        None => ("付けた印は改善の記録に入ります", th.ink_faint),
    };
    note(surface, r, words, color, strength, look.ground);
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
        for b in picks(th, r) {
            out.push(b);
        }
        if given(look.value).is_some() {
            out.push(take_back(th, r));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let next = match control {
        0 | 1 => u16::from(control) + 1,
        2 if given(tried.value).is_some() => 0,
        _ => return None,
    };
    (next != tried.value).then(|| tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "rating",
    group: ShellPartGroupV1::Base,
    name: "役に立ったかの印",
    role: "提案や自己改善の結果に、本人が「役に立った・立たなかった」を付ける。改善の記録に入る",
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
    play_ms: MOVE_MS + SHOW_MS + TOUCH_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! button（ボタン）: the shell's button (`widgets::button`) through all of
//! what it starts: lit when the pointer comes, down while held, then the
//! work's progress filling it from the left with the words of the work,
//! and at the end a mark drawn stroke by stroke with the words of how it
//! went.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// What a button says while it waits, works, and after.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Words<'a> {
    pub ready: &'a str,
    pub working: &'a str,
    pub done: &'a str,
    pub failed: &'a str,
}

/// How long the sample's work takes.
pub(in super::super) const WORK_MS: u64 = 1_400;

/// How high a button is.
pub(in super::super) fn height(th: &ShellThemeV1) -> i32 {
    scaled(th, 28)
}

/// How wide a button that says any of `words` is.
pub(in super::super) fn width(th: &ShellThemeV1, words: &Words<'_>) -> i32 {
    let mark = scaled(th, 18);
    [words.ready, words.working, words.done, words.failed]
        .iter()
        .map(|w| widgets::button_width(th, w))
        .max()
        .unwrap_or(0)
        + mark
}

/// The words a button says in `state`.
fn said<'a>(words: &Words<'a>, state: ShellPartStateV1) -> &'a str {
    match state {
        ShellPartStateV1::Running => words.working,
        ShellPartStateV1::Done => words.done,
        ShellPartStateV1::Failed => words.failed,
        _ => words.ready,
    }
}

/// A button in `r` in the state of `look`, waiting at `level`. While it
/// works it is `progress` (0.0 to 1.0) along. `control` is which of the
/// part's controls it is, for the pointer's touch.
pub(in super::super) fn draw_button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    level: ButtonLevel,
    words: &Words<'_>,
    progress: f32,
    control: u8,
) {
    let th = surface.th;
    let state = look.state;
    let touch = look.touch_of(control);
    match state {
        ShellPartStateV1::Idle | ShellPartStateV1::Hover | ShellPartStateV1::Pressed => {
            let (lit, pressed) = match state {
                ShellPartStateV1::Hover => (look.out(0, TOUCH_MS), false),
                ShellPartStateV1::Pressed => (1.0, true),
                _ => (
                    widgets::touch_amount(touch, None, false),
                    touch == Touch::Pressed,
                ),
            };
            widgets::button(surface, r, words.ready, level, lit, pressed);
            return;
        }
        ShellPartStateV1::Disabled => {
            kit::disabled_button(surface, r, words.ready);
            return;
        }
        _ => {}
    }
    let (edge, mark) = match state {
        ShellPartStateV1::Done => (th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => (th.attention, Some(kit::Mark::Cross)),
        _ => (th.brand_low, None),
    };
    // A button that was filled lets its ground go as the work begins.
    let going = 1.0 - look.out(0, TOUCH_MS);
    if state == ShellPartStateV1::Running && level == ButtonLevel::Primary && going > 0.0 {
        paint::fill_round_rect(
            surface,
            r,
            widgets::BUTTON_RADIUS,
            th.ink,
            (255.0 * going) as u8,
        );
    }
    if state == ShellPartStateV1::Running {
        let w = libm::roundf(r.w as f32 * progress.clamp(0.0, 1.0)) as i32;
        if w > 0 {
            paint::fill_round_rect(
                surface,
                ShellRect { w, ..r },
                widgets::BUTTON_RADIUS,
                th.brand_low,
                58,
            );
        }
    }
    paint::stroke_round_rect(surface, r, widgets::BUTTON_RADIUS, edge, 150);
    // The words, after the mark when there is one, in the middle.
    let style = th.text(widgets::BUTTON_TEXT_PX, th.ink);
    let now = said(words, state);
    let before = look.from.map(|from| said(words, from));
    let mark_w = if mark.is_some() { scaled(&th, 18) } else { 0 };
    let w = paint::measure(now, style) + mark_w;
    let x = r.x + (r.w - w) / 2;
    let cy = r.y + r.h / 2;
    if let Some(which) = mark {
        let size = scaled(&th, 12) as f32;
        kit::mark(
            surface,
            x as f32,
            cy as f32 - size / 2.0,
            size,
            which,
            kit::mark_drawn(look),
            edge,
        );
    }
    let t = look.out(0, MOVE_MS);
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let old = before.filter(|b| *b != now).map(|b| {
        let bw = paint::measure(b, style);
        (b, r.x + (r.w - bw) / 2)
    });
    let top = th.text_top(cy, widgets::BUTTON_TEXT_PX);
    let inner = kit::grown(r, -1);
    if let Some((old_words, old_x)) = old.filter(|_| t < 1.0) {
        let place = super::super::motion::swap::swap(t, travel);
        let faded = th.text(
            widgets::BUTTON_TEXT_PX,
            kit::faded(look.ground, th.ink, place.old_strength),
        );
        let _ = kit::text_in(
            surface,
            inner,
            old_x,
            top + libm::roundf(place.old_dy) as i32,
            faded,
            old_words,
        );
        let coming = th.text(
            widgets::BUTTON_TEXT_PX,
            kit::faded(look.ground, th.ink, place.new_strength),
        );
        let _ = kit::text_in(
            surface,
            inner,
            x + mark_w,
            top + libm::roundf(place.new_dy) as i32,
            coming,
            now,
        );
    } else {
        let _ = kit::text_in(surface, inner, x + mark_w, top, style, now);
    }
}

/// True while a button in `look` changes from frame to frame.
pub(in super::super) fn button_moving(look: &PartLook, working_ms: u64) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.within(working_ms.max(MOVE_MS)),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

// ---- the sample -------------------------------------------------------------------

const WORDS: Words<'static> = Words {
    ready: "入れる",
    working: "入れています",
    done: "入れました",
    failed: "入れられません",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th, &WORDS) + scaled(th, 8),
        height(th) + scaled(th, 8),
    )
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let (w, h) = (width(th, &WORDS), height(th));
    ShellRect {
        x: r.x + (r.w - w) / 2,
        y: r.y + (r.h - h) / 2,
        w,
        h,
    }
}

/// How far the sample's work has come at `look`.
fn progress(look: &PartLook) -> f32 {
    if look.trying {
        look.progress(0, WORK_MS)
    } else {
        // The state shown on its own stops a little past half way.
        0.62 * look.out(0, WORK_MS * 62 / 100)
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    draw_button(
        surface,
        button_rect(&th, r),
        look,
        ButtonLevel::Primary,
        &WORDS,
        progress(look),
        0,
    );
}

fn moving(look: &PartLook) -> bool {
    button_moving(
        look,
        if look.trying {
            WORK_MS
        } else {
            WORK_MS * 62 / 100
        },
    )
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The work ends by itself.
    if tried.state == ShellPartStateV1::Running && look.since_ms >= WORK_MS {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= WORK_MS;
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !matches!(
        look.state,
        ShellPartStateV1::Running | ShellPartStateV1::Disabled
    ) {
        out.push(button_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    Some(match look.state {
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            ShellPartsTryV1::start(tried.part, now_ms)
        }
        ShellPartStateV1::Running => return None,
        _ => tried.going(ShellPartStateV1::Running, now_ms),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "button",
    group: ShellPartGroupV1::Base,
    name: "ボタン",
    role: "押すと始まる操作。押したあとは進み具合を中に満たし、終わると印と結果の言葉に変わる",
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
    play_ms: WORK_MS + MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

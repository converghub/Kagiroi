//! progress-tracker（段階の進み）: a task in named steps — fetch, check,
//! unpack, add — each with a short bar. The step at work fills its bar at
//! the pace of its work and its name stands out; a finished step's bar
//! turns to the color of what is in order. A line under them says what is
//! being done now, and at the end what came of it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How a step stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Step {
    /// Not reached.
    Ahead,
    /// At work, its bar this far along (0.0 to 1.0).
    At(f32),
    /// Done, `t` (0.0 to 1.0) into turning to the color of what is done.
    Done(f32),
    /// Where it went wrong.
    Wrong,
}

/// The steps, each with its name and how it stands, in `r`'s top.
pub(in super::super) fn draw_steps(
    surface: &mut Surface<'_>,
    r: ShellRect,
    steps: &[(&str, Step)],
) {
    let th = surface.th;
    let n = steps.len().max(1) as i32;
    let gap = scaled(&th, 6);
    let w = (r.w - gap * (n - 1)) / n;
    let bar_h = scaled(&th, 3);
    for (at, (name, step)) in steps.iter().enumerate() {
        let x = r.x + at as i32 * (w + gap);
        let bar = ShellRect {
            x,
            y: r.y,
            w,
            h: bar_h,
        };
        paint::fill_round_rect(surface, bar, 2, th.line, 20);
        let (fill, color, ink): (f32, Rgb, Rgb) = match step {
            Step::Ahead => (0.0, th.brand, th.ink_faint),
            Step::At(p) => (*p, th.brand, th.ink),
            Step::Done(t) => (1.0, paint::mix(th.brand, th.ok, *t), th.ink_soft),
            Step::Wrong => (1.0, th.attention, th.attention),
        };
        let fw = libm::roundf(w as f32 * fill.clamp(0.0, 1.0)) as i32;
        if fw > 0 {
            paint::fill_round_rect(surface, ShellRect { w: fw, ..bar }, 2, color, 255);
        }
        let _ = paint::text(
            surface,
            x,
            r.y + bar_h + scaled(&th, 5),
            th.text(11, ink),
            name,
            w,
        );
    }
}

// ---- the sample -------------------------------------------------------------------

/// The sample's steps: their names, what the line says during each, and
/// how long each takes, as in the design.
const STEPS: [(&str, &str, u64); 4] = [
    ("取得", "取得しています", 1_300),
    ("照合", "sha256 と署名を照合しています", 600),
    ("展開", "展開しています", 800),
    ("世代に追加", "世代に追加しています", 450),
];
/// The whole work.
const WORK_MS: u64 = 1_300 + 600 + 800 + 450;
/// The size the sample fetches, in tenths of a MiB.
const TENTHS: u64 = 52;

const START: Words<'static> = Words {
    ready: "入れる",
    working: "入れる",
    done: "入れる",
    failed: "入れる",
};
const AGAIN: Words<'static> = Words {
    ready: "もう一度",
    ..START
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 344), scaled(th, 66))
}

/// How the sample's steps stand `t` into the work.
fn steps_at(t: u64) -> ([(&'static str, Step); 4], usize, u64) {
    let mut out = [("", Step::Ahead); 4];
    let mut start = 0;
    let mut current = STEPS.len();
    let mut into = 0;
    for (at, (name, _, ms)) in STEPS.iter().enumerate() {
        out[at].0 = name;
        out[at].1 = if t >= start + ms {
            Step::Done(super::super::motion::progress(t - start - ms, MOVE_MS))
        } else if t >= start {
            current = current.min(at);
            into = t - start;
            Step::At((t - start) as f32 / *ms as f32)
        } else {
            Step::Ahead
        };
        start += ms;
    }
    (out, current, into)
}

/// What the sample shows in `look`: the steps, and the line under them
/// with its mark.
fn shown(
    look: &PartLook,
) -> (
    [(&'static str, Step); 4],
    super::super::super::format::ShellText,
    Option<kit::Mark>,
) {
    use super::super::super::format::{plain, text};
    match look.state {
        ShellPartStateV1::Running => {
            let t = if look.at_rest_now() {
                // At rest the work stands in its second step.
                1_300 + 260
            } else if look.trying {
                look.since_ms.min(WORK_MS - 1)
            } else {
                look.since_ms % (WORK_MS + 600)
            };
            let (steps, current, into) = steps_at(t.min(WORK_MS - 1));
            let line = if current == 0 {
                let tenths = (into * TENTHS / STEPS[0].2 + 4).min(TENTHS);
                text(format_args!(
                    "取得しています　{}.{} / 5.2 MiB",
                    tenths / 10,
                    tenths % 10
                ))
            } else {
                plain(STEPS[current.min(STEPS.len() - 1)].1)
            };
            (steps, line, None)
        }
        ShellPartStateV1::Done => {
            let (steps, _, _) = steps_at(WORK_MS + MOVE_MS);
            (
                steps,
                plain("入りました。rg が使えます"),
                Some(kit::Mark::Check),
            )
        }
        ShellPartStateV1::Failed => {
            let (mut steps, _, _) = steps_at(1_300 + MOVE_MS);
            steps[1].1 = Step::Wrong;
            (
                steps,
                plain("照合で合いませんでした。何も入れていません"),
                Some(kit::Mark::Cross),
            )
        }
        _ => (
            steps_at(0).0.map(|(name, _)| (name, Step::Ahead)),
            plain("確認を待っています"),
            None,
        ),
    }
}

fn line_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + scaled(th, 32)
}

fn button_rect(th: &ShellThemeV1, r: ShellRect, words: &Words<'_>) -> ShellRect {
    let w = widgets::button_width(th, words.ready);
    let h = scaled(th, 26);
    ShellRect {
        x: r.right() - w,
        y: line_y(th, r) + scaled(th, 8) - h / 2,
        w,
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let (steps, line, mark) = shown(look);
    draw_steps(surface, r, &steps);
    let cy = line_y(&th, r) + scaled(&th, 8);
    let mut x = r.x;
    if let Some(which) = mark {
        let size = scaled(&th, 12) as f32;
        let color = match which {
            kit::Mark::Check => th.ok,
            kit::Mark::Cross => th.attention,
        };
        kit::mark(
            surface,
            x as f32,
            cy as f32 - size / 2.0,
            size,
            which,
            kit::mark_drawn(look),
            color,
        );
        x += scaled(&th, 18);
    }
    let right = if look.trying {
        button_rect(&th, r, &AGAIN).x - scaled(&th, 10)
    } else {
        r.right()
    };
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 12),
        th.text(12, th.ink_soft),
        line.as_str(),
        right - x,
    );
    if look.trying && look.state != ShellPartStateV1::Running {
        let words = if look.state == ShellPartStateV1::Idle {
            &START
        } else {
            &AGAIN
        };
        let mut one = *look;
        one.state = ShellPartStateV1::Idle;
        let level = if look.state == ShellPartStateV1::Idle {
            ButtonLevel::Primary
        } else {
            ButtonLevel::Normal
        };
        button::draw_button(
            surface,
            button_rect(&th, r, words),
            &one,
            level,
            words,
            0.0,
            0,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS.max(MOVE_MS)),
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    match look.state {
        ShellPartStateV1::Idle => out.push(button_rect(th, r, &START)),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => out.push(button_rect(th, r, &AGAIN)),
        _ => {}
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match look.state {
        ShellPartStateV1::Idle => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            Some(ShellPartsTryV1::start(tried.part, now_ms))
        }
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "progress-tracker",
    group: ShellPartGroupV1::Overlay,
    name: "段階の進み",
    role: "取得・照合・展開・世代に追加のように、作業を名前の付いた段階で見せる。今の段階の棒が仕事の速さで満ち、終わった段階は色が変わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: WORK_MS + 600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

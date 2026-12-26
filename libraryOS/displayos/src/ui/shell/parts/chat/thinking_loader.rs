//! thinking-loader（作業中の表示）: what an agent is doing now, in one
//! pill. Its rays turn and a light passes over its words while it works;
//! when it moves on to the next step the words make way for the next ones
//! and the pill takes their width; a count in the words steps on digit by
//! digit. When the work ends the rays give way to a mark and the words say
//! how long it took.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::motion::swap;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, ShellPartsTryV1, kit,
    scaled,
};
use crate::ui::text::vector::VectorTextStyle;

/// What the pill says at one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Words<'a> {
    Plain(&'a str),
    /// Words with a count in them: before it, the count, after it.
    Count(&'a str, u32, &'a str),
}

/// The pill's text size.
const PX: u16 = super::super::super::theme::SHELL_TEXT_BODY;

fn style(th: &ShellThemeV1, color: Rgb) -> VectorTextStyle {
    th.text(PX, color)
}

/// The pill's ground: a card's, a little toward the line.
fn pill_ground(th: &ShellThemeV1) -> Rgb {
    paint::mix(th.card, th.line, 0.035)
}

fn count_text(n: u32) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{n}"))
}

/// How wide the words are.
fn words_w(th: &ShellThemeV1, words: &Words<'_>) -> i32 {
    let st = style(th, th.ink);
    match words {
        Words::Plain(s) => paint::measure(s, st),
        Words::Count(a, n, b) => {
            paint::measure(a, st)
                + paint::measure(count_text(*n).as_str(), st)
                + paint::measure(b, st)
        }
    }
}

/// How the pill shows: what it said before and says now, since when the
/// words are changing, and the count that stepped on.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Pill<'a> {
    pub now: Words<'a>,
    pub before: Option<Words<'a>>,
    /// How long ago the words changed; `None`: long ago.
    pub changed_ms: Option<u64>,
    /// How long ago the count stepped on from one less.
    pub counted_ms: Option<u64>,
    pub spin: Spin,
    /// The light over the words, while the work goes on.
    pub light_ms: Option<u64>,
}

/// The pill, its left end at `r`'s left and its middle across `r`.
pub(in super::super) fn draw_pill(surface: &mut Surface<'_>, r: ShellRect, pill: &Pill<'_>) {
    let th = surface.th;
    let h = scaled(&th, 30);
    let pad_l = scaled(&th, 10);
    let pad_r = scaled(&th, 12);
    let gap = scaled(&th, 9);
    let icon = scaled(&th, 14);
    let ground = pill_ground(&th);
    let t = pill.changed_ms.map_or(1.0, |since| {
        super::super::super::motion::ease_out(super::super::motion::progress(since, MOVE_MS))
    });
    let now_w = words_w(&th, &pill.now);
    let label_w = match pill.before.filter(|_| t < 1.0) {
        Some(before) => swap::width(words_w(&th, &before), now_w, t),
        None => now_w,
    };
    let w = (pad_l + icon + gap + label_w + pad_r).min(r.w);
    let cy = r.y + r.h / 2;
    let body = ShellRect {
        x: r.x,
        y: cy - h / 2,
        w,
        h,
    };
    paint::fill_round_rect(surface, body, h / 2, ground, 255);
    paint::stroke_round_rect(surface, body, h / 2, th.line, th.line_alpha.max(24));
    paint::blend_rect(
        surface,
        ShellRect {
            x: body.x + h / 2,
            y: body.y + 1,
            w: body.w - h,
            h: 1,
        },
        th.line,
        th.edge_alpha.max(8),
    );
    let icon_cx = (body.x + pad_l + icon / 2) as f32;
    spinner::draw_rays(surface, icon_cx, cy as f32, icon as f32, pill.spin, th.ink);
    // The words, in their box: they change inside it.
    let lh = scaled(&th, 20);
    let x = body.x + pad_l + icon + gap;
    let words_box = ShellRect {
        x,
        y: cy - lh / 2,
        w: (body.right() - pad_r - x).max(0),
        h: lh,
    };
    let top = th.text_top(cy, PX);
    let working = pill.light_ms.is_some();
    let ink = if working { th.ink_soft } else { th.ink };
    match pill.before.filter(|_| t < 1.0) {
        Some(before) => {
            let travel = SWAP_PX * th.font_scale as f32 / 100.0;
            let place = swap::swap(t, travel);
            let before_ink = th.ink_soft;
            words(
                surface,
                words_box,
                x,
                top + libm::roundf(place.old_dy) as i32,
                &before,
                kit::faded(ground, before_ink, place.old_strength),
                None,
                None,
                ground,
            );
            words(
                surface,
                words_box,
                x,
                top + libm::roundf(place.new_dy) as i32,
                &pill.now,
                kit::faded(ground, ink, place.new_strength),
                None,
                None,
                ground,
            );
        }
        None => words(
            surface,
            words_box,
            x,
            top,
            &pill.now,
            ink,
            pill.light_ms
                .map(|elapsed| kit::Sheen::over_words(x, now_w, elapsed)),
            pill.counted_ms,
            ground,
        ),
    }
}

/// The words at (`x`, `y`) in `color`, cut to `clip`, with the light over
/// them and the count stepping on when given.
fn words(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    words: &Words<'_>,
    color: Rgb,
    sheen: Option<kit::Sheen>,
    counted_ms: Option<u64>,
    ground: Rgb,
) {
    let th = surface.th;
    let st = style(&th, color);
    let bright = th.ink;
    match words {
        Words::Plain(s) => {
            let _ = kit::text_sheen(surface, clip, x, y, st, s, bright, sheen);
        }
        Words::Count(a, n, b) => {
            let aw = kit::text_sheen(surface, clip, x, y, st, a, bright, sheen);
            let now = count_text(*n);
            let nx = x + aw;
            let t = counted_ms.map_or(1.0, |since| {
                super::super::super::motion::ease_out(super::super::motion::progress(
                    since, TOUCH_MS,
                ))
            });
            let was = count_text(n.saturating_sub(1));
            let nw = if t < 1.0 && *n > 0 {
                paint::text_roll(
                    surface,
                    nx,
                    y,
                    st,
                    was.as_str(),
                    now.as_str(),
                    t,
                    clip.right() - nx,
                    ground,
                )
            } else {
                kit::text_sheen(surface, clip, nx, y, st, now.as_str(), bright, sheen)
            };
            let _ = kit::text_sheen(surface, clip, nx + nw, y, st, b, bright, sheen);
        }
    }
}

// ---- the sample -------------------------------------------------------------------

/// The sample's steps: what it says from when, in milliseconds from the
/// start, as the design's sample does it.
const STEPS: [(u64, Words<'static>); 4] = [
    (0, Words::Plain("調べています")),
    (1_500, Words::Plain("システムコールの回数を読んでいます")),
    (3_200, Words::Count("記録 ", 1, " 件を読んでいます")),
    (5_220, Words::Plain("原因をまとめています")),
];
/// The count steps on every this long, from 1 to `COUNT_TO`.
const COUNT_STEP_MS: u64 = 120;
const COUNT_TO: u32 = 12;
/// When the sample's work ends.
const WORK_MS: u64 = 6_720;
const DONE: Words<'static> = Words::Plain("14 秒で調べ終わりました");
const FAILED: Words<'static> = Words::Plain("18 秒で止まりました");

/// What the sample says `t` into its work: the words, the words before them
/// and how long ago they changed, and how long ago the count stepped on. On
/// a pass after the first (`again`) the first step comes after the last.
fn step_at(t: u64, again: bool) -> (Words<'static>, Option<Words<'static>>, u64, Option<u64>) {
    let at = STEPS.iter().rposition(|(from, _)| t >= *from).unwrap_or(0);
    let (from, words) = STEPS[at];
    let before = match at.checked_sub(1) {
        Some(b) => Some(STEPS[b].1),
        None if again => Some(STEPS[STEPS.len() - 1].1),
        None => None,
    };
    match words {
        Words::Count(a, _, b) => {
            let steps = ((t - from) / COUNT_STEP_MS).min(u64::from(COUNT_TO - 1));
            let n = 1 + steps as u32;
            let counted = (n > 1).then(|| t - from - steps * COUNT_STEP_MS);
            (Words::Count(a, n, b), before, t - from, counted)
        }
        _ => (words, before, t - from, None),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let widest = STEPS
        .iter()
        .map(|(_, words)| words_w(th, words))
        .chain([
            words_w(th, &DONE),
            words_w(th, &Words::Count("記録 ", 12, " 件を読んでいます")),
        ])
        .max()
        .unwrap_or(0);
    (
        scaled(th, 10 + 14 + 9 + 12) + widest + scaled(th, 4),
        scaled(th, 34),
    )
}

/// The pill of the sample in `look`.
fn pill_of(look: &PartLook) -> Pill<'static> {
    let spin = Spin::of(look);
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    match look.state {
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            let now = if look.state == ShellPartStateV1::Done {
                DONE
            } else {
                FAILED
            };
            Pill {
                now,
                before: Some(STEPS[STEPS.len() - 1].1),
                changed_ms: moving.then_some(look.since_ms),
                counted_ms: None,
                spin,
                light_ms: None,
            }
        }
        _ if !moving => Pill {
            now: STEPS[1].1,
            before: None,
            changed_ms: None,
            counted_ms: None,
            spin,
            light_ms: None,
        },
        _ => {
            // On its own the running state goes through its steps again
            // and again; the sample to try goes through them once.
            let t = if look.trying {
                look.since_ms.min(WORK_MS - 1)
            } else {
                look.since_ms % WORK_MS
            };
            let again = !look.trying && look.since_ms >= WORK_MS;
            let (now, before, changed, counted) = step_at(t, again);
            Pill {
                now,
                before,
                changed_ms: Some(changed),
                counted_ms: counted,
                spin,
                light_ms: Some(look.clock_ms),
            }
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    draw_pill(surface, r, &pill_of(look));
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The sample to try starts at work and ends by itself.
    look.state = ShellPartStateV1::Running;
    if !look.at_rest_now() && look.since_ms >= WORK_MS {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= WORK_MS;
    } else if look.at_rest_now() {
        look.state = ShellPartStateV1::Done;
    }
    look
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "thinking-loader",
    group: ShellPartGroupV1::Chat,
    name: "作業中の表示",
    role: "エージェントが今していることを一行で示す。段階が変わると言葉が入れ替わり、終わると印とかかった時間を出す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: WORK_MS + MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    ..PartV1::BASE
};

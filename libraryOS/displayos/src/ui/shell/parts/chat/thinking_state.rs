//! thinking-state（考えの段階）: the steps an agent's work went through,
//! one row each as its record arrives: what the step was, what came of it
//! and how long it took. The step at work has a turning ring and its
//! seconds go on; a step that ended gets its check, and the next one comes
//! up under it. No step is listed before its record arrives: the list
//! grows, it is never a plan filled in. The head says which step it is on;
//! when the work ends it says how many steps it took and the list can be
//! folded under it. When a step fails it gets a cross and the head says
//! where it stopped.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::select;
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{coming, secs};

/// One step as its record has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Step<'a> {
    pub name: &'a str,
    pub detail: &'a str,
    /// How long it took, once it ended.
    pub took_ms: u64,
}

/// Where a step stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Mark {
    /// At work for `elapsed_ms`, its ring on the motion clock.
    Now { clock: Option<u64>, elapsed_ms: u64 },
    /// Ended well, its check drawn `drawn` of the way.
    Done(f32),
    /// Failed, its cross drawn `drawn` of the way.
    Failed(f32),
}

/// How high a step's row is.
pub(in super::super) fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// How high the head is.
pub(in super::super) fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 28)
}

/// A step's row at `r`: its mark on the line that joins the steps, its
/// name and what came of it, and its time at the right; `coming` as it
/// rises in, `last` when no line goes on below it.
pub(in super::super) fn draw_step(
    surface: &mut Surface<'_>,
    r: ShellRect,
    step: &Step<'_>,
    mark: Mark,
    last: bool,
    coming: (i32, f32),
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = coming;
    if strength <= 0.0 {
        return;
    }
    let y = r.y + dy;
    let dot_cx = r.x + scaled(&th, 8);
    let name_cy = y + scaled(&th, 9);
    // The line to the next step.
    if !last {
        paint::blend_rect(
            surface,
            ShellRect {
                x: dot_cx,
                y: name_cy + scaled(&th, 8),
                w: 1,
                h: r.h - scaled(&th, 12),
            },
            th.line,
            (f32::from(th.line_alpha.max(40)) * strength) as u8,
        );
    }
    let size = scaled(&th, 12);
    match mark {
        Mark::Now { clock, .. } => spinner::draw_ring(
            surface,
            dot_cx as f32,
            name_cy as f32,
            size as f32,
            if strength >= 1.0 {
                Spin::Turning(clock)
            } else {
                Spin::Waiting
            },
        ),
        Mark::Done(drawn) | Mark::Failed(drawn) => {
            let which = if matches!(mark, Mark::Done(_)) {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                (dot_cx - size / 2) as f32,
                (name_cy - size / 2) as f32,
                size as f32,
                which,
                drawn,
                kit::faded(ground, spinner::mark_color(&th, which), strength),
            );
        }
    }
    let x = r.x + scaled(&th, 22);
    let time = match mark {
        Mark::Now { elapsed_ms, .. } => secs(elapsed_ms),
        _ => secs(step.took_ms),
    };
    let time_style = kit::digits(th.text(11, kit::faded(ground, th.ink_faint, strength)));
    let tw = paint::text_right(
        surface,
        r.right(),
        th.text_top(name_cy, 11),
        time_style,
        time.as_str(),
        scaled(&th, 60),
    );
    let room = (r.right() - tw - scaled(&th, 8) - x).max(0);
    let now = matches!(mark, Mark::Now { .. });
    let name_ink = match mark {
        Mark::Failed(_) => th.attention,
        _ if now => th.ink,
        _ => th.ink_soft,
    };
    let _ = paint::text(
        surface,
        x,
        th.text_top(name_cy, 12),
        th.text(12, kit::faded(ground, name_ink, strength)),
        step.name,
        room,
    );
    let detail_cy = name_cy + scaled(&th, 14);
    let _ = paint::text(
        surface,
        x,
        th.text_top(detail_cy, 11),
        th.text(11, kit::faded(ground, th.ink_faint, strength)),
        step.detail,
        r.right() - x,
    );
}

/// The head of the steps in `r`: the sign of how the work stands, what it
/// says (changed from `before` `t` of the way), its time and the chevron of
/// the fold (`open`, when it folds).
pub(in super::super) fn draw_head(
    surface: &mut Surface<'_>,
    r: ShellRect,
    sign: Mark,
    words: &str,
    before: Option<&str>,
    t: f32,
    time: &str,
    open: Option<f32>,
    lit: f32,
    ground: Rgb,
) {
    let th = surface.th;
    if lit > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 6), th.line, (18.0 * lit) as u8);
    }
    let cy = r.y + r.h / 2;
    let size = scaled(&th, 13);
    let sx = r.x + scaled(&th, 8);
    match sign {
        Mark::Now { clock, .. } => spinner::draw_ring(
            surface,
            sx as f32,
            cy as f32,
            size as f32,
            Spin::Turning(clock),
        ),
        Mark::Done(drawn) | Mark::Failed(drawn) => {
            let which = if matches!(sign, Mark::Done(_)) {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                (sx - size / 2) as f32,
                (cy - size / 2) as f32,
                size as f32,
                which,
                drawn,
                spinner::mark_color(&th, which),
            );
        }
    }
    let mut right = r.right() - scaled(&th, 4);
    if let Some(open) = open {
        select::draw_chevron(surface, right - scaled(&th, 6), cy, open, th.ink_faint);
        right -= scaled(&th, 18);
    }
    let time_style = kit::digits(th.text(11, th.ink_faint));
    let tw = paint::text_right(
        surface,
        right,
        th.text_top(cy, 11),
        time_style,
        time,
        scaled(&th, 70),
    );
    let x = r.x + scaled(&th, 22);
    let clip = ShellRect {
        x,
        y: r.y,
        w: (right - tw - scaled(&th, 8) - x).max(0),
        h: r.h,
    };
    let style = th.text(12, th.ink).semibold();
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    kit::text_swap(
        surface,
        clip,
        x,
        th.text_top(cy, 12),
        before.filter(|b| *b != words).map(|b| (b, style)),
        (words, style),
        t,
        travel,
        ground,
    );
}

// ---- the sample: how the busy accept4 was looked into ------------------------------------

const STEPS: [Step<'static>; 4] = [
    Step {
        name: "システムコールの回数を数える",
        detail: "displayos が accept4 を毎秒 約 5,000 回",
        took_ms: 800,
    },
    Step {
        name: "接続待ちの処理を読む",
        detail: "listen.rs の 40〜44 行",
        took_ms: 400,
    },
    Step {
        name: "ホスト側の Claude に頼む",
        detail: "直した版のビルドと検査。証拠 2 件を付けた",
        took_ms: 1_600,
    },
    Step {
        name: "結果を確かめる",
        detail: "accept4 は 0 回。CPU は 0.01 コア",
        took_ms: 900,
    },
];
/// The step the failed state stops at.
const FAILED_AT: usize = 2;
const FAILED_DETAIL: &str = "ホスト側の Claude に届きません（MCP）";
/// The step the running state on its own is at.
const RUNNING_AT: usize = 2;

/// When step `k` of the sample starts.
const fn start_of(k: usize) -> u64 {
    let mut at = 0;
    let mut i = 0;
    while i < k {
        at += STEPS[i].took_ms;
        i += 1;
    }
    at
}

/// When the sample's work ends.
const END_MS: u64 = start_of(STEPS.len());

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + scaled(th, 4) + row_h(th) * STEPS.len() as i32,
    )
}

/// The words of the head.
fn head_words(n: usize, state: ShellPartStateV1) -> format::ShellText {
    match state {
        ShellPartStateV1::Done => format::text(format_args!("{n} 段階で調べました")),
        ShellPartStateV1::Failed => format::text(format_args!("{n} 段階目で止まりました")),
        _ => format::text(format_args!("調べています · {n} 段階目")),
    }
}

/// Draws the sample: `n` steps arrived, the last at work `elapsed` (or
/// ended as `end` says), step `k` arriving `since(k)` ago.
fn draw_steps(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    n: usize,
    end: ShellPartStateV1,
    elapsed: u64,
    since: &dyn Fn(usize) -> Option<u64>,
    head: (Option<&str>, f32, Option<f32>),
    landed_ms: Option<u64>,
) {
    let th = surface.th;
    let ground = look.ground;
    let clock = (look.clock_ms != 0 && !look.at_rest_now()).then_some(look.clock_ms);
    let words = head_words(n, end);
    let sign = match end {
        ShellPartStateV1::Done => Mark::Done(landed(landed_ms)),
        ShellPartStateV1::Failed => Mark::Failed(landed(landed_ms)),
        _ => Mark::Now {
            clock,
            elapsed_ms: elapsed,
        },
    };
    let total = match end {
        ShellPartStateV1::Running => start_of(n - 1) + elapsed,
        ShellPartStateV1::Failed => start_of(n - 1) + elapsed,
        _ => END_MS,
    };
    let (before, t, open) = head;
    let head_r = ShellRect {
        h: head_h(&th),
        ..r
    };
    draw_head(
        surface,
        head_r,
        sign,
        words.as_str(),
        before,
        t,
        secs(total).as_str(),
        open,
        look.lit(0),
        ground,
    );
    let open_k = open.unwrap_or(1.0);
    let list = ShellRect {
        y: head_r.bottom() + scaled(&th, 4),
        h: libm::roundf(row_h(&th) as f32 * n as f32 * open_k) as i32,
        ..r
    };
    if list.h <= 0 {
        return;
    }
    kit::inside(surface, list, |surface, at| {
        let dx = at.x - list.x;
        let dy = at.y - list.y;
        for (k, step) in STEPS[..n].iter().enumerate() {
            let last = k + 1 == n;
            let mut step = *step;
            let mark = if !last {
                Mark::Done(landed(since(k + 1)))
            } else {
                match end {
                    ShellPartStateV1::Done => Mark::Done(landed(landed_ms)),
                    ShellPartStateV1::Failed => {
                        step.detail = FAILED_DETAIL;
                        Mark::Failed(landed(landed_ms))
                    }
                    _ => Mark::Now {
                        clock,
                        elapsed_ms: elapsed,
                    },
                }
            };
            let row = ShellRect {
                x: r.x + dx,
                y: list.y + dy + k as i32 * row_h(&th),
                w: r.w,
                h: row_h(&th),
            };
            draw_step(
                surface,
                row,
                &step,
                mark,
                last,
                coming(&th, since(k)),
                ground,
            );
        }
    });
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    match look.state {
        ShellPartStateV1::Running => {
            // The third step has just come and is at work.
            let since = |k: usize| {
                t.filter(|_| k == RUNNING_AT)
                    .filter(|t| *t < SHOW_MS.max(kit::MARK_MS))
            };
            let before = head_words(RUNNING_AT, ShellPartStateV1::Running);
            draw_steps(
                surface,
                r,
                look,
                RUNNING_AT + 1,
                ShellPartStateV1::Running,
                t.unwrap_or(STEPS[RUNNING_AT].took_ms / 2),
                &|k| since(k),
                (Some(before.as_str()), look.out(0, MOVE_MS), None),
                None,
            );
        }
        state => {
            let n = if state == ShellPartStateV1::Failed {
                FAILED_AT + 1
            } else {
                STEPS.len()
            };
            let landing = t.filter(|t| *t < kit::MARK_MS);
            let before = head_words(n, ShellPartStateV1::Running);
            draw_steps(
                surface,
                r,
                look,
                n,
                state,
                STEPS[n - 1].took_ms,
                &|_| None,
                (
                    Some(before.as_str()),
                    look.out(0, MOVE_MS),
                    (state == ShellPartStateV1::Done).then_some(1.0),
                ),
                landing,
            );
        }
    }
}

// ---- the sample to try: the steps come, then fold -----------------------------------------

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    if t < END_MS {
        let n = (0..STEPS.len()).filter(|k| start_of(*k) <= t).count();
        let at = start_of(n - 1);
        let since = |k: usize| -> Option<u64> {
            let s = t - start_of(k).min(t);
            (s < SHOW_MS.max(kit::MARK_MS)).then_some(s)
        };
        let before = (n > 1).then(|| head_words(n - 1, ShellPartStateV1::Running));
        draw_steps(
            surface,
            r,
            look,
            n,
            ShellPartStateV1::Running,
            t - at,
            &since,
            (
                before.as_ref().map(|b| b.as_str()),
                ease_out(progress(t - at, MOVE_MS)),
                None,
            ),
            None,
        );
        return;
    }
    // Ended: it folds and opens when its head is pressed.
    let since = value_since(look);
    let k = eased(since, 0, MOVE_MS);
    let open = if look.value & 1 == 0 { k } else { 1.0 - k };
    let ended = (moving && t - END_MS < kit::MARK_MS + MOVE_MS).then(|| t - END_MS);
    let before = head_words(STEPS.len(), ShellPartStateV1::Running);
    draw_steps(
        surface,
        r,
        look,
        STEPS.len(),
        ShellPartStateV1::Done,
        0,
        &|_| None,
        (
            Some(before.as_str()),
            ended.map_or(1.0, |e| ease_out(progress(e, MOVE_MS))),
            Some(open),
        ),
        ended,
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

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(END_MS + kit::MARK_MS + MOVE_MS) || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && (look.at_rest_now() || look.since_ms >= END_MS) {
        out.push(ShellRect { h: head_h(th), ..r });
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    (now_ms.saturating_sub(tried.at_ms) >= END_MS).then(|| tried.valued(tried.value ^ 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "thinking-state",
    group: ShellPartGroupV1::Chat,
    name: "考えの段階",
    role: "作業がたどった段階を、記録が届くたびに 1 行ずつ足して並べ、今の段階を示す。終わるとたためる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + kit::MARK_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

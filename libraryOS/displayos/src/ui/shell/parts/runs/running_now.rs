//! running-now（今動いているもの）: what is at work right now — Claude Code
//! in the guest, Claude on the host, a cloned VM — a row each, with who
//! runs it and for how long. A row's ring turns and its time goes on while
//! its record says it runs; when it ends, the ring gives way to a mark, the
//! row stays a moment and then leaves, the rows below closing up; the
//! count in the head rolls to the new number. Each row can be stopped.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, button, dot, length, text_fit};

/// One thing at work.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Work<'a> {
    pub who: Who,
    pub what: &'a str,
    /// How long it ran before the sample began.
    pub before_ms: u64,
}

const WORK: [Work<'static>; 3] = [
    Work {
        who: Who::Guest,
        what: "accept4 の空回りを調べる",
        before_ms: 134_000,
    },
    Work {
        who: Who::Host,
        what: "displayos の候補をビルドする",
        before_ms: 9_800,
    },
    Work {
        who: Who::System,
        // The record's `seq` 14: the broken panel 3.0.0 on its trial.
        what: "パネル 3.0.0 の試用（20 秒まで）",
        before_ms: 6_000,
    },
];

/// When each ends in the sample to try, after it starts.
const ENDS_MS: [u64; 3] = [2_600, 1_500, 3_800];
/// How long an ended row stays before it leaves.
const STAYS_MS: u64 = 1_100;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 380),
        scaled(th, 40) + row_h(th) * WORK.len() as i32 + scaled(th, 8),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 32)
}

/// How a row ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Done,
    Stopped,
    Failed,
}

/// How row `at` stands in `look`: when it ended (since how long ago) and
/// how, or still at work.
fn row_end(look: &PartLook, at: usize) -> Option<(u64, End)> {
    if !look.trying {
        return match look.state {
            ShellPartStateV1::Done => Some((look.since_ms, End::Done)),
            ShellPartStateV1::Failed => {
                Some((look.since_ms, if at == 2 { End::Failed } else { End::Done }))
            }
            _ => None,
        };
    }
    let stopped = look.value & (1 << at) != 0;
    if look.at_rest_now() {
        return Some((REST, if stopped { End::Stopped } else { End::Done }));
    }
    let since = look.since_ms;
    let natural = since.checked_sub(ENDS_MS[at]).map(|ago| (ago, End::Done));
    let stop = if stopped {
        let fresh = look.was & (1 << at) == 0;
        Some((if fresh { look.value_since_ms } else { REST }, End::Stopped))
    } else {
        None
    };
    match (natural, stop) {
        // Whichever came first.
        (Some(n), Some(s)) => Some(if s.0 >= n.0 { s } else { n }),
        (n, s) => n.or(s),
    }
}

/// How far row `at` has left, 0.0 (in its place) to 1.0 (gone).
fn left_of(look: &PartLook, at: usize) -> f32 {
    if !look.trying {
        return 0.0;
    }
    match row_end(look, at) {
        Some((REST, _)) => 1.0,
        Some((ago, _)) if ago >= STAYS_MS => {
            ease_out(super::super::motion::progress(ago - STAYS_MS, MOVE_MS))
        }
        _ => 0.0,
    }
}

/// How many rows are at work, how many were before the last change, and
/// how long ago it changed.
fn count(look: &PartLook) -> (usize, usize, u64) {
    let ends: [Option<(u64, End)>; 3] = core::array::from_fn(|at| row_end(look, at));
    let now = ends.iter().filter(|e| e.is_none()).count();
    if !look.trying {
        let was = if look.state == ShellPartStateV1::Running || look.state == ShellPartStateV1::Idle
        {
            now
        } else {
            WORK.len()
        };
        return (now, was, if look.moves() { look.since_ms } else { REST });
    }
    let last = ends
        .iter()
        .flatten()
        .map(|(ago, _)| *ago)
        .min()
        .unwrap_or(REST);
    (now, now + usize::from(last != REST), last)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn stop_rect(th: &ShellThemeV1, r: ShellRect, y: i32) -> ShellRect {
    let w = widgets::button_width(th, "止める");
    let h = scaled(th, 24);
    ShellRect {
        x: r.right() - scaled(th, 8) - w,
        y: y + (row_h(th) - h) / 2,
        w,
        h,
    }
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let idle = look.state == ShellPartStateV1::Idle && !look.trying;
    // The head, with the count.
    let head_cy = r.y + pad + scaled(&th, 6);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "動いているもの",
        r.w / 2,
    );
    let (now, was, ago) = if idle { (0, 0, REST) } else { count(look) };
    let style = kit::digits(th.text(13, th.ink));
    let elapsed = (ago != REST && was != now && look.clock_ms != 0).then_some(ago);
    let (old, new) = (
        format::text(format_args!("{was}")),
        format::text(format_args!("{now}")),
    );
    // The count, then its unit: "3 件".
    let unit_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "件",
        scaled(&th, 20),
    );
    kit::ticker(
        surface,
        r.right() - pad - unit_w - scaled(&th, 4),
        th.text_top(head_cy, 13),
        style,
        old.as_str(),
        new.as_str(),
        2,
        elapsed,
        TICKER_MS,
    );
    let top = r.y + scaled(&th, 40);
    if idle || (look.trying && (0..WORK.len()).all(|at| left_of(look, at) >= 1.0)) {
        let cy = top + row_h(&th) / 2;
        let strength = if look.trying {
            let gone = (0..WORK.len())
                .filter_map(|at| row_end(look, at).map(|(ago, _)| ago))
                .min()
                .unwrap_or(REST);
            if gone == REST {
                1.0
            } else {
                ease_out(super::super::motion::progress(
                    gone.saturating_sub(STAYS_MS + MOVE_MS),
                    MOVE_MS,
                ))
            }
        } else {
            1.0
        };
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(cy, 12),
            th.text(12, kit::faded(look.ground, th.ink_soft, strength)),
            "動いているものはありません",
            r.w - pad * 2,
        );
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(cy + scaled(&th, 20), 11),
            th.text(11, kit::faded(look.ground, th.ink_faint, strength)),
            "次は 22:30 の「測る」です",
            r.w - pad * 2,
        );
        return;
    }
    let rh = row_h(&th);
    let mut y = top;
    for (at, work) in WORK.iter().enumerate() {
        let left = left_of(look, at);
        if left >= 1.0 {
            continue;
        }
        let strength = 1.0 - left;
        let end = row_end(look, at);
        let cy = y + rh / 2;
        let fade = |c| kit::faded(look.ground, c, strength);
        // The ring, or the mark it gave way to.
        let icon = scaled(&th, 14) as f32;
        let icon_cx = (r.x + pad) as f32 + icon / 2.0;
        let spin = match end {
            None => Spin::Turning((turns(look)).then_some(look.clock_ms)),
            Some((ago, how)) => {
                let mut ended = *look;
                ended.since_ms = ago;
                Spin::Ended {
                    mark: if how == End::Done {
                        kit::Mark::Check
                    } else {
                        kit::Mark::Cross
                    },
                    t: ended.out(0, MOVE_MS),
                    drawn: kit::mark_drawn(&ended),
                }
            }
        };
        if strength >= 1.0 {
            if let (Some((_, End::Stopped)), Spin::Ended { t, drawn, .. }) = (end, spin) {
                let b = icon + 2.0;
                kit::ring(
                    surface,
                    icon_cx,
                    cy as f32,
                    icon / 2.0 - 1.0,
                    (icon * 1.5 / 14.0).max(1.0),
                    (th.line, 60),
                    th.brand,
                    None,
                    1.0 - t,
                );
                kit::mark(
                    surface,
                    icon_cx - b / 2.0,
                    cy as f32 - b / 2.0,
                    b,
                    kit::Mark::Cross,
                    drawn,
                    th.ink_soft,
                );
            } else {
                spinner::draw_ring(surface, icon_cx, cy as f32, icon, spin);
            }
        }
        // Who, and what.
        let x = r.x + pad + scaled(&th, 22);
        dot(
            surface,
            x as f32 + 3.0,
            cy as f32,
            3.0,
            work.who.color(&th),
            strength,
        );
        let who_style = th.text(11, fade(th.ink_faint));
        let who_w = paint::text(
            surface,
            x + scaled(&th, 10),
            th.text_top(cy, 11),
            who_style,
            work.who.short(),
            scaled(&th, 60),
        );
        let stop = stop_rect(&th, r, y);
        // The time it has run, or how it ended.
        let taken = match end {
            None => {
                let running = if look.trying {
                    look.since_ms.min(u64::MAX / 4)
                } else if turns(look) {
                    look.since_ms
                } else {
                    0
                };
                Some(length(
                    work.before_ms + if look.at_rest_now() { 0 } else { running },
                ))
            }
            Some((_, End::Done)) if !look.trying => Some(length(work.before_ms)),
            _ => None,
        };
        let said = match end {
            Some((_, End::Stopped)) => Some("止めた"),
            Some((_, End::Failed)) => Some("応答なし · 2.0.0 に戻した"),
            Some((_, End::Done)) if look.trying => Some("終わった"),
            _ => None,
        };
        let right_end = if end.is_none() {
            stop.x - scaled(&th, 8)
        } else {
            r.right() - pad
        };
        let right_w = match (taken, said) {
            (_, Some(words)) => paint::text_right(
                surface,
                right_end,
                th.text_top(cy, 11),
                th.text(
                    11,
                    fade(if matches!(end, Some((_, End::Failed))) {
                        th.attention
                    } else {
                        th.ink_faint
                    }),
                ),
                words,
                scaled(&th, 150),
            ),
            (Some(text), None) => paint::text_right(
                surface,
                right_end,
                th.text_top(cy, 11),
                kit::digits(th.text(11, fade(th.ink_faint))),
                text.as_str(),
                scaled(&th, 80),
            ),
            _ => 0,
        };
        let what_x = x + scaled(&th, 10) + who_w + scaled(&th, 8);
        let _ = text_fit(
            surface,
            what_x,
            th.text_top(cy, 12),
            th.text(12, fade(if end.is_some() { th.ink_soft } else { th.ink })),
            work.what,
            right_end - right_w - scaled(&th, 8) - what_x,
        );
        if end.is_none() {
            button(surface, stop, look, at as u8, "止める", ButtonLevel::Quiet);
        }
        y += libm::roundf(rh as f32 * strength) as i32;
    }
}

/// True while the rows at work turn and count on: in the sample to try,
/// and in the state of work going on.
fn turns(look: &PartLook) -> bool {
    look.clock_ms != 0
        && !look.at_rest_now()
        && (look.trying || look.state == ShellPartStateV1::Running)
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        let working = (0..WORK.len()).any(|at| row_end(look, at).is_none());
        let settling = (0..WORK.len()).any(|at| {
            row_end(look, at).is_some_and(|(ago, _)| ago < STAYS_MS + MOVE_MS * 2 + TICKER_MS)
        });
        return working || settling;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(MOVE_MS.max(kit::MARK_MS).max(TICKER_MS + 45))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying
        && look.state != ShellPartStateV1::Running
        && look.state != ShellPartStateV1::Hover
    {
        return out;
    }
    let rh = row_h(th);
    let mut y = r.y + scaled(th, 40);
    for at in 0..WORK.len() {
        let left = left_of(look, at);
        if left >= 1.0 {
            continue;
        }
        if row_end(look, at).is_none() {
            out.push(stop_rect(th, r, y));
        }
        y += libm::roundf(rh as f32 * (1.0 - left)) as i32;
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    // The controls are the stop buttons of the rows still at work.
    let at = (0..WORK.len())
        .filter(|at| left_of(&look, *at) < 1.0 && row_end(&look, *at).is_none())
        .nth(usize::from(control))?;
    Some(tried.valued(tried.value | (1 << at), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "running-now",
    group: ShellPartGroupV1::Runs,
    name: "今動いているもの",
    role: "動いている作業（ゲスト内の Claude、ホスト側の Claude、複製した VM）の一覧と経過の時間。終わると印になって行が抜け、件数が回る。行ごとに止められる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 6_000,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

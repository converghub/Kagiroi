//! deep-research-progress（調べものの進み）: a long look into something,
//! as far as its records say: the phases it has gone through as one bar,
//! each phase as long as it took (the one at work at the right end), how
//! many records, files and pieces of evidence it has read, and the last
//! sources it read, the newest coming in on top. Nothing guesses how much
//! is left: there is no share done, only what was read and how long it
//! took, as of the last record. When it ends the head says so with what it
//! rests on; stopped at its limit it says what it kept.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, coming};
use super::cited_answer::Kind;

/// What the records of a look into something say at one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Record<'a> {
    /// When, in seconds from its start.
    pub at_s: u32,
    /// The phase it is in, by its place in the phases.
    pub phase: usize,
    /// How many records, files and pieces of evidence were read so far.
    pub read: [u32; 3],
    /// What it read with this record.
    pub source: (Kind, &'a str),
}

/// How long the counts roll when a record changes them.
const ROLL_MS: u64 = TOUCH_MS * 2 + STAGGER_MS * 3;

/// The names of the counts.
const COUNTED: [&str; 3] = ["記録", "ファイル", "証跡"];

/// `s` seconds as minutes and seconds.
pub(in super::super) fn minutes(s: u32) -> format::ShellText {
    if s < 60 {
        format::text(format_args!("{s} 秒"))
    } else {
        format::text(format_args!("{} 分 {} 秒", s / 60, s % 60))
    }
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn bar_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn counts_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn source_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// How long each phase took at `record` (the last one up to it), in
/// seconds, of `phases`.
fn spans(records: &[Record<'_>], upto: usize, phases: usize, end_s: Option<u32>) -> [u32; 4] {
    let mut out = [0u32; 4];
    let now = end_s.unwrap_or(records[upto].at_s);
    let mut starts = [u32::MAX; 4];
    for record in &records[..=upto] {
        let p = record.phase.min(3);
        starts[p] = starts[p].min(record.at_s);
    }
    // The first phase began with the look, before its first record.
    if let Some(first) = records.first() {
        starts[first.phase.min(3)] = 0;
    }
    for p in 0..phases.min(4) {
        if starts[p] == u32::MAX {
            continue;
        }
        let next = (p + 1..phases.min(4))
            .map(|q| starts[q])
            .find(|s| *s != u32::MAX)
            .unwrap_or(now);
        out[p] = next.saturating_sub(starts[p]);
    }
    out
}

/// The bar of phases in `r`: each phase as wide as it took, `t` of the way
/// from the widths `was` to `now`; the phase at work, `at`, in the light,
/// or the one it stopped in (`stopped`) in the attention color.
fn draw_phases(
    surface: &mut Surface<'_>,
    r: ShellRect,
    names: &[&str],
    was: [u32; 4],
    now: [u32; 4],
    t: f32,
    at: Option<usize>,
    stopped: Option<usize>,
    ground: Rgb,
) {
    let th = surface.th;
    let total = |s: [u32; 4]| s.iter().sum::<u32>().max(1) as f32;
    let (tw, tn) = (total(was), total(now));
    let bar = ShellRect {
        h: scaled(&th, 6),
        ..r
    };
    paint::fill_round_rect(surface, bar, bar.h / 2, th.line, 14);
    let mut x = bar.x as f32;
    let gap = scaled(&th, 2) as f32;
    for (p, name) in names.iter().enumerate().take(4) {
        let share = was[p] as f32 / tw + (now[p] as f32 / tn - was[p] as f32 / tw) * t;
        let w = share * bar.w as f32;
        if w < 1.0 {
            continue;
        }
        let seg = ShellRect {
            x: libm::roundf(x) as i32,
            y: bar.y,
            w: (libm::roundf(x + w - gap) as i32 - libm::roundf(x) as i32).max(1),
            h: bar.h,
        };
        let (color, alpha) = if at == Some(p) {
            (th.brand, 230)
        } else if stopped == Some(p) {
            (th.attention, 200)
        } else {
            (th.ok, 150)
        };
        paint::fill_round_rect(surface, seg, bar.h / 2, color, alpha);
        let label = th.text(
            11,
            if at == Some(p) {
                th.ink_soft
            } else {
                th.ink_faint
            },
        );
        let lw = paint::measure(name, label);
        if lw <= seg.w + gap as i32 {
            let _ = paint::text(
                surface,
                seg.x,
                th.text_top(bar.bottom() + scaled(&th, 10), 11),
                label,
                name,
                seg.w + gap as i32,
            );
        }
        x += w;
    }
    let _ = ground;
}

/// The counts in a row from `x` with their middle at `cy`, each changed
/// from `was` `since` ago, rolling.
fn draw_counts(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    now: [u32; 3],
    was: [u32; 3],
    since: Option<u64>,
) {
    let th = surface.th;
    let label = th.text(11, th.ink_faint);
    let value = th.text(12, th.ink).semibold();
    let mut at = x;
    for k in 0..3 {
        let lw = paint::text(
            surface,
            at,
            th.text_top(cy, 11),
            label,
            COUNTED[k],
            scaled(&th, 60),
        );
        at += lw + scaled(&th, 4);
        let (n, w) = (
            format::text(format_args!("{}", now[k])),
            format::text(format_args!("{}", was[k])),
        );
        let cols = n.as_str().len().max(w.as_str().len());
        let width = kit::ticker_width(value, cols);
        kit::ticker(
            surface,
            at + width,
            th.text_top(cy, 12),
            value,
            w.as_str(),
            n.as_str(),
            cols,
            since.filter(|_| now[k] != was[k]),
            TOUCH_MS * 2,
        );
        at += width + scaled(&th, 14);
    }
}

// ---- the sample: what used the CPU while the guest waited, looked into at night ------------

const TITLE: &str = "待機中の CPU の使い道";
const PHASES: [&str; 3] = ["集める", "読む", "比べる"];
const RECORDS: [Record<'static>; 6] = [
    Record {
        at_s: 12,
        phase: 0,
        read: [40, 0, 0],
        source: (Kind::Klog, "#4700〜4811（displayos）"),
    },
    Record {
        at_s: 220,
        phase: 0,
        read: [64, 0, 1],
        source: (Kind::Calls, "syscalls/displayos-10s.json"),
    },
    Record {
        at_s: 365,
        phase: 1,
        read: [70, 6, 1],
        source: (Kind::File, "displayos/src/runtime/listen.rs"),
    },
    Record {
        at_s: 570,
        phase: 1,
        read: [88, 14, 1],
        source: (Kind::File, "displayos/src/runtime/poll.rs"),
    },
    Record {
        at_s: 840,
        phase: 2,
        read: [120, 21, 2],
        source: (Kind::Klog, "#4812〜4890（netos）"),
    },
    Record {
        at_s: 1_065,
        phase: 2,
        read: [128, 23, 4],
        source: (Kind::Evidence, "evidence/clone-vm/compare.json"),
    },
];
/// When each record arrives as the sample plays it back, from its start.
const ARRIVALS: [u64; 6] = [0, 420, 900, 1_350, 1_850, 2_450];
/// When it ends as played back, and the seconds it took as recorded.
const END_MS: u64 = 3_000;
const END_S: u32 = 1_270;
/// The record the running state on its own stands at.
const RUNNING_AT: usize = 3;
const LIMIT_S: u32 = 1_200;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + bar_h(th) + counts_h(th) + source_h(th) * 3 + scaled(th, 8),
    )
}

/// How the sample stands: the last record that arrived, and how it ended.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Going,
    Done,
    Stopped,
}

/// The sample in `r` at record `at` (it arrived `since` ago), ended as
/// `end` says (`ended` ago), with the try's button when given.
fn draw_research(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    at: usize,
    since: Option<u64>,
    end: End,
    ended: Option<u64>,
    button: Option<(&str, f32, bool)>,
) {
    let th = surface.th;
    let ground = look.ground;
    let pad = scaled(&th, 4);
    let x = r.x + pad;
    let right = r.right() - pad;
    let head_cy = r.y + head_h(&th) / 2;
    // The head: how it stands, what is looked into, how long as of the
    // last record.
    let size = scaled(&th, 13);
    match end {
        End::Going => spinner::draw_ring(
            surface,
            (x + size / 2) as f32,
            head_cy as f32,
            size as f32,
            Spin::Turning((look.clock_ms != 0).then_some(look.clock_ms)),
        ),
        End::Done | End::Stopped => {
            let which = if end == End::Done {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                x as f32,
                (head_cy - size / 2) as f32,
                size as f32,
                which,
                landed(ended),
                if end == End::Done {
                    th.ok
                } else {
                    th.attention
                },
            );
        }
    }
    let shown_s = match end {
        End::Done => END_S,
        End::Stopped => LIMIT_S,
        End::Going => RECORDS[at].at_s,
    };
    let time = minutes(shown_s);
    let time_style = kit::digits(th.text(11, th.ink_faint));
    let tw = paint::text_right(
        surface,
        right,
        th.text_top(head_cy, 11),
        time_style,
        time.as_str(),
        r.w / 2,
    );
    let title_x = x + size + scaled(&th, 8);
    let title = match end {
        End::Going => TITLE,
        End::Done => "調べ終わりました · 根拠 4 件",
        End::Stopped => "上限の 20 分で止めました",
    };
    let title_style = th
        .text(
            12,
            if end == End::Stopped {
                th.attention
            } else {
                th.ink
            },
        )
        .semibold();
    let title_ink = kit::faded(
        ground,
        title_style.color,
        if end == End::Going {
            1.0
        } else {
            eased(ended, 0, SHOW_MS)
        },
    );
    let _ = paint::text(
        surface,
        title_x,
        th.text_top(head_cy, 12),
        crate::ui::text::vector::VectorTextStyle {
            color: title_ink,
            ..title_style
        },
        title,
        (right - tw - scaled(&th, 8) - title_x).max(0),
    );
    // The phases, as long as each took.
    let bar = ShellRect {
        x,
        y: r.y + head_h(&th) + scaled(&th, 2),
        w: right - x,
        h: bar_h(&th) - scaled(&th, 4),
    };
    let end_s = match end {
        End::Going => None,
        End::Done => Some(END_S),
        End::Stopped => Some(LIMIT_S),
    };
    let now = spans(&RECORDS, at, PHASES.len(), end_s);
    let was = if at > 0 && end == End::Going {
        spans(&RECORDS, at - 1, PHASES.len(), None)
    } else {
        now
    };
    let t = since.map_or(1.0, |s| eased(Some(s), 0, MOVE_MS));
    draw_phases(
        surface,
        bar,
        &PHASES,
        was,
        now,
        t,
        (end == End::Going).then_some(RECORDS[at].phase),
        (end == End::Stopped).then_some(RECORDS[at].phase),
        ground,
    );
    // The counts.
    let counts_cy = bar.y + bar_h(&th) + counts_h(&th) / 2 - scaled(&th, 2);
    let before = if at > 0 { RECORDS[at - 1].read } else { [0; 3] };
    draw_counts(surface, x, counts_cy, RECORDS[at].read, before, since);
    // The last sources read, the newest on top.
    let list = ShellRect {
        x,
        y: counts_cy + counts_h(&th) / 2 + scaled(&th, 2),
        w: right - x,
        h: source_h(&th) * 3,
    };
    // The newest comes down into the top as the others make room under it;
    // the oldest of four goes out at the foot.
    let p = coming(&th, since).1;
    kit::inside(surface, list, |surface, at_r| {
        let (dx, dy) = (at_r.x - list.x, at_r.y - list.y);
        for k in 0..4 {
            let Some(index) = at.checked_sub(k) else {
                break;
            };
            if k == 3 && p >= 1.0 {
                break;
            }
            let (kind, path) = RECORDS[index].source;
            let strength = match k {
                0 => p,
                3 => 1.0 - p,
                _ => 1.0,
            };
            let y = list.y + dy + libm::roundf((k as f32 - 1.0 + p) * source_h(&th) as f32) as i32;
            let cy = y + source_h(&th) / 2;
            let ink = kit::faded(ground, th.ink_faint, strength);
            let kw = paint::text(
                surface,
                list.x + dx,
                th.text_top(cy, 11),
                th.text(11, ink),
                kind.words(),
                scaled(&th, 56),
            );
            let px = list.x + dx + kw.max(scaled(&th, 44)) + scaled(&th, 6);
            let style = kit::digits(th.text(11, kit::faded(ground, th.ink_soft, strength)));
            let shown = ai_answer::fit(path, style, list.right() + dx - px);
            let _ = paint::text(
                surface,
                px,
                th.text_top(cy, 11),
                style,
                &shown,
                list.right() + dx - px,
            );
        }
    });
    if let Some((words, lit, pressed)) = button {
        let b = stop_rect(&th, r);
        widgets::button(surface, b, words, ButtonLevel::Normal, lit, pressed);
    }
}

fn stop_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, "もう一度");
    let h = scaled(th, 24);
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.bottom() - h,
        w,
        h,
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    match look.state {
        ShellPartStateV1::Running => draw_research(
            surface,
            r,
            look,
            RUNNING_AT,
            t.filter(|t| *t < SHOW_MS.max(ROLL_MS)),
            End::Going,
            None,
            None,
        ),
        state => draw_research(
            surface,
            r,
            look,
            RECORDS.len() - 1,
            None,
            if state == ShellPartStateV1::Done {
                End::Done
            } else {
                End::Stopped
            },
            t.filter(|t| *t < kit::MARK_MS + SHOW_MS),
            None,
        ),
    }
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 30))
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let card = ShellRect {
        h: r.h - scaled(&th, 30),
        ..r
    };
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let touch = look.touch_of(0);
    let lit = widgets::touch_amount(touch, None, false);
    let pressed = touch == Touch::Pressed;
    if look.state == ShellPartStateV1::Failed {
        // Stopped at the record it had reached.
        let at = usize::from(look.value).min(RECORDS.len() - 1);
        draw_research(
            surface,
            card,
            look,
            at,
            None,
            End::Stopped,
            moving
                .then_some(look.since_ms)
                .filter(|t| *t < kit::MARK_MS + SHOW_MS),
            None,
        );
    } else {
        let t = if moving { look.since_ms } else { u64::MAX };
        if t < END_MS {
            let (n, since) = ai_answer::arrived(&ARRIVALS, t);
            draw_research(
                surface,
                card,
                look,
                n.max(1) - 1,
                (since < SHOW_MS.max(ROLL_MS)).then_some(since),
                End::Going,
                None,
                None,
            );
        } else {
            draw_research(
                surface,
                card,
                look,
                RECORDS.len() - 1,
                None,
                End::Done,
                (moving && t - END_MS < kit::MARK_MS + SHOW_MS).then(|| t - END_MS),
                None,
            );
        }
    }
    let running = look.state != ShellPartStateV1::Failed && moving && look.since_ms < END_MS;
    let b = stop_rect(&th, r);
    widgets::button(
        surface,
        b,
        if running { "止める" } else { "もう一度" },
        ButtonLevel::Normal,
        lit,
        pressed,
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
        return match look.state {
            ShellPartStateV1::Failed => look.within(kit::MARK_MS + SHOW_MS),
            _ => look.within(END_MS + kit::MARK_MS + SHOW_MS),
        };
    }
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        _ => look.within(kit::MARK_MS + SHOW_MS),
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        out.push(stop_rect(th, r));
    }
    out
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state != ShellPartStateV1::Failed {
        look.state = if !look.at_rest_now() && look.since_ms < END_MS {
            ShellPartStateV1::Running
        } else {
            ShellPartStateV1::Done
        };
    }
    look
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    Some(match look.state {
        ShellPartStateV1::Running => {
            let (n, _) = ai_answer::arrived(&ARRIVALS, look.since_ms);
            ShellPartsTryV1 {
                value: (n.max(1) - 1) as u16,
                ..tried.going(ShellPartStateV1::Failed, now_ms)
            }
        }
        _ => ShellPartsTryV1::start(tried.part, now_ms),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "deep-research-progress",
    group: ShellPartGroupV1::Chat,
    name: "調べものの進み",
    role: "長い調査を、たどった段階の長さの帯、読んだ記録・ファイル・証跡の数、最後に読んだ出どころで示す。残りの見込みは出さない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
};

//! latency-range（遅れの幅）: the spread of the runs of a base and a
//! candidate measured one after the other, a row each on a scale of
//! seconds: a bar from the fastest to the slowest run, each run a ring,
//! the median a bold tick with its value. A run past the scale is an arrow
//! at the scale's end; one that failed is counted with a cross. A new run
//! lands as a ring and the median moves to its new place on a spring. A
//! reference without runs (the Mac) is a striped band.
//!
//! The sample is measured (pkg-chromium, 2026-12-08): seconds from `codex
//! login` to the login form, the base image and the candidate run in turn
//! in a cloned VM, in the order they were run. The Mac's 1.0 to 1.2 s and
//! the goal 2.75 s are the user's.

extern crate alloc;

use alloc::vec::Vec;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, SHOW_MS, TOUCH_MS, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading, Scale};

/// One row: what was measured, of which build, and its runs; or a band of
/// reference without runs.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Row<'a> {
    pub name: &'a str,
    pub of: &'a str,
    pub runs: &'a [Reading],
    pub band: Option<(f32, f32)>,
    pub color: Rgb,
}

/// The median of the values among `runs`.
pub(in super::super) fn median(runs: &[Reading]) -> Option<f32> {
    let mut v: Vec<f32> = runs.iter().filter_map(|r| r.value()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

/// How a row comes to the look it has: its median moving from `was`, and
/// its newest run landing, `since` ago.
#[derive(Clone, Copy, Debug, Default)]
pub(in super::super) struct Change {
    pub was_median: Option<f32>,
    pub since: Option<u64>,
    /// The newest run has just come: its value is written by it.
    pub fresh: bool,
}

fn layout(th: &ShellThemeV1, r: ShellRect) -> (ShellRect, i32) {
    let plot_r = ShellRect {
        x: r.x + scaled(th, 92),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 92) - scaled(th, 72),
        h: scaled(th, 60),
    };
    (plot_r, scaled(th, 20))
}

/// The rows in `r`, on `scale`, with the goal; row `chosen` lit by `lit`.
pub(in super::super) fn draw_rows(
    surface: &mut Surface<'_>,
    r: ShellRect,
    rows: &[Row<'_>],
    scale: &Scale,
    goal: Option<f32>,
    changes: &[Change],
    chosen: Option<(usize, f32)>,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let (plot_r, row_h) = layout(&th, r);
    let x_of = |v: f32| scale.at(v, plot_r.x as f32, (plot_r.right() - 1) as f32);
    // The scale's lines, and its values under the rows.
    for k in 0..scale.ticks() {
        let x = libm::roundf(x_of(scale.tick(k))) as i32;
        plot::vrule(
            surface,
            x,
            plot_r.y,
            plot_r.bottom(),
            th.line,
            plot::grid_alpha(&th),
        );
    }
    plot::x_axis(
        surface,
        r,
        plot_r,
        scale,
        plot_r.bottom() + scaled(&th, 8),
        "秒",
        false,
    );
    if let Some(goal) = goal {
        let x = libm::roundf(x_of(goal)) as i32;
        plot::vdash(
            surface,
            x,
            plot_r.y - scaled(&th, 2),
            plot_r.bottom(),
            th.ink_soft,
            190,
            scaled(&th, 3),
            scaled(&th, 3),
        );
    }
    for (k, row) in rows.iter().enumerate() {
        let cy = plot_r.y + row_h * k as i32 + row_h / 2;
        let band_r = ShellRect {
            x: r.x,
            y: cy - row_h / 2,
            w: r.w,
            h: row_h,
        };
        if let Some((at, lit)) = chosen.filter(|(at, _)| *at == k) {
            paint::fill_round_rect(surface, band_r, scaled(&th, 4), th.line, (22.0 * lit) as u8);
            let _ = at;
        }
        let name_w = plot::words(surface, band_r, r.x, cy, th.text(12, th.ink), row.name);
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 8),
                ..band_r
            },
            r.x + name_w + scaled(&th, 6),
            cy,
            plot::digits(&th, 11, th.ink_faint),
            row.of,
        );
        let right_x = plot_r.right() + scaled(&th, 8);
        if let Some((lo, hi)) = row.band {
            if hi < scale.lo {
                // Below the scale: an arrow at its start, and the words.
                let x = plot_r.x as f32 + 1.0;
                let h = scaled(&th, 4) as f32;
                let y = cy as f32;
                plot::fill_poly(
                    surface,
                    &[(x - h * 0.2, y), (x + h * 1.4, y - h), (x + h * 1.4, y + h)],
                    row.color,
                    255,
                );
                let _ = plot::words(
                    surface,
                    band_r,
                    plot_r.x + scaled(&th, 10),
                    cy,
                    plot::note(&th, th.ink_faint),
                    "目盛りより左",
                );
            } else {
                let (a, b) = (x_of(lo.max(scale.lo)), x_of(hi.min(scale.hi)));
                plot::fill(
                    surface,
                    ShellRect {
                        x: libm::roundf(a) as i32,
                        y: cy - scaled(&th, 4),
                        w: libm::roundf(b - a).max(2.0) as i32,
                        h: scaled(&th, 8),
                    },
                    Fill::Stripes,
                    row.color,
                    1.0,
                );
            }
            let s = format::text(format_args!(
                "約 {}〜{}",
                plot::number(f64::from(lo), 1).as_str(),
                plot::number(f64::from(hi), 1).as_str()
            ));
            let _ = plot::words(
                surface,
                band_r,
                right_x,
                cy,
                plot::note(&th, th.ink_soft),
                s.as_str(),
            );
            continue;
        }
        let change = changes.get(k).copied().unwrap_or_default();
        let values: Vec<f32> = row.runs.iter().filter_map(|r| r.value()).collect();
        let failed = row.runs.iter().filter(|r| **r == Reading::Failed).count();
        let pending = row.runs.iter().any(|r| *r == Reading::Pending);
        if !values.is_empty() {
            let lo = values
                .iter()
                .copied()
                .fold(f32::MAX, f32::min)
                .max(scale.lo);
            let hi = values
                .iter()
                .copied()
                .fold(f32::MIN, f32::max)
                .min(scale.hi);
            let (a, b) = (x_of(lo), x_of(hi));
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: libm::roundf(a) as i32,
                    y: cy - scaled(&th, 2),
                    w: (libm::roundf(b - a) as i32).max(2),
                    h: scaled(&th, 4),
                },
                scaled(&th, 2),
                row.color,
                80,
            );
        }
        // Each run, the newest landing.
        let newest = row.runs.iter().rposition(|r| r.value().is_some());
        for (at, run) in row.runs.iter().enumerate() {
            let Reading::Value(v) = run else { continue };
            let grow = match (Some(at) == newest, change.since) {
                (true, Some(t)) => ease_spring(super::super::motion::progress(t, SHOW_MS)),
                _ => 1.0,
            };
            if *v > scale.hi {
                let x = plot_r.right() as f32 - 1.0;
                let h = scaled(&th, 4) as f32 * grow.min(1.0);
                plot::fill_poly(
                    surface,
                    &[
                        (x + h * 1.2, cy as f32),
                        (x - h * 0.6, cy as f32 - h),
                        (x - h * 0.6, cy as f32 + h),
                    ],
                    row.color,
                    255,
                );
                continue;
            }
            plot::marker(
                surface,
                plot::Marker::Circle,
                x_of(*v),
                cy as f32,
                scaled(&th, 7) as f32,
                row.color,
                true,
                ground,
                grow,
            );
            if Some(at) == newest && change.fresh {
                let text = plot::number(f64::from(*v), 2);
                let style = plot::digits(&th, 11, kit::faded(ground, th.ink, grow.clamp(0.0, 1.0)));
                let w = paint::measure(text.as_str(), style);
                let _ = plot::words(
                    surface,
                    band_r,
                    libm::roundf(x_of(*v)) as i32 - w - scaled(&th, 6),
                    cy - scaled(&th, 6),
                    style,
                    text.as_str(),
                );
            }
        }
        // The median: a bold tick, moving to its new place.
        let mut label_x = right_x;
        if let Some(m) = median(row.runs) {
            let t = plot::bar_t(change.since);
            let shown = change.was_median.map_or(m, |w| plot::lerp(w, m, t));
            let x = libm::roundf(x_of(shown.clamp(scale.lo, scale.hi))) as i32;
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: x - 1,
                    y: cy - scaled(&th, 6),
                    w: 3,
                    h: scaled(&th, 12),
                },
                1,
                row.color,
                255,
            );
            let w = plot::words(
                surface,
                band_r,
                label_x,
                cy,
                plot::note(&th, th.ink_faint),
                "中央",
            );
            label_x += w + scaled(&th, 3);
            let s = plot::number(f64::from(m), 2);
            let w = plot::words(
                surface,
                band_r,
                label_x,
                cy,
                plot::digits(&th, 11, th.ink),
                s.as_str(),
            );
            label_x += w + scaled(&th, 5);
        }
        if pending {
            let size = scaled(&th, 11) as f32;
            plot::missing(
                surface,
                Reading::Pending,
                label_x as f32 + size / 2.0,
                cy as f32,
                size,
                look,
                1.0,
            );
            label_x += size as i32 + scaled(&th, 4);
        }
        if failed > 0 {
            let size = scaled(&th, 9) as f32;
            kit::mark(
                surface,
                label_x as f32,
                cy as f32 - size / 2.0,
                size,
                kit::Mark::Cross,
                1.0,
                th.attention,
            );
            let s = format::text(format_args!("{failed}"));
            let _ = plot::words(
                surface,
                band_r,
                label_x + size as i32 + scaled(&th, 2),
                cy,
                plot::digits(&th, 11, th.attention),
                s.as_str(),
            );
        }
    }
}

// ---- the sample -------------------------------------------------------------------

/// The runs in the order they were run (pkg-chromium): which row, and what
/// came of it.
const ORDER: [(usize, Reading); 10] = [
    (0, Reading::Value(2.79)),
    (1, Reading::Value(2.92)),
    (0, Reading::Value(2.58)),
    (0, Reading::Failed),
    (1, Reading::Value(2.85)),
    (1, Reading::Value(2.44)),
    (0, Reading::Value(8.57)),
    (1, Reading::Value(2.44)),
    (0, Reading::Value(2.77)),
    (1, Reading::Value(2.52)),
];

/// The runs of `row` among the first `n` of `ORDER`; the `n`-th pending
/// when `pending`.
fn runs_of(row: usize, n: usize, pending: bool) -> Vec<Reading> {
    ORDER[..n]
        .iter()
        .enumerate()
        .filter(|(_, (r, _))| *r == row)
        .map(|(at, (_, run))| {
            if pending && at + 1 == n {
                Reading::Pending
            } else {
                *run
            }
        })
        .collect()
}

const SCALE: Scale = Scale::new(2.2, 3.0, 0.2);
const TITLE: &str = "codex login からフォームまで（秒、複製した VM で交互に）";

const NEXT: Words<'static> = Words {
    ready: "次の回を測る",
    working: "測っています",
    done: "次の回を測る",
    failed: "次の回を測る",
};
const MEASURE_MS: u64 = 700;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116) + scaled(th, 30))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w: button::width(th, &NEXT),
        h,
    }
}

/// What the sample shows in `look`: the runs of each row, how they change,
/// the row pointed at, and the line under the rows (with its mark).
struct Shown {
    rows: [Vec<Reading>; 2],
    of: [&'static str; 2],
    changes: [Change; 2],
    chosen: Option<(usize, f32)>,
    line: ShellText,
    mark: Option<kit::Mark>,
}

fn verdict(rows: &[Vec<Reading>; 2]) -> (ShellText, Option<kit::Mark>) {
    match (median(&rows[0]), median(&rows[1])) {
        (Some(b), Some(c)) if c <= b => (
            format::text(format_args!(
                "候補は基準より中央値で {} 秒速い",
                plot::number(f64::from(b - c), 2).as_str()
            )),
            Some(kit::Mark::Check),
        ),
        (Some(b), Some(c)) => (
            format::text(format_args!(
                "候補は基準より中央値で {} 秒遅い",
                plot::number(f64::from(c - b), 2).as_str()
            )),
            Some(kit::Mark::Cross),
        ),
        _ => (format::plain("比べる値がまだそろっていません"), None),
    }
}

fn readout(row: usize, runs: &[Reading]) -> ShellText {
    let mut out = format::text(format_args!("{}　", ["基準", "候補", "Mac"][row]));
    for (k, run) in runs.iter().enumerate() {
        let part = match run {
            Reading::Value(v) => plot::number(f64::from(*v), 2),
            Reading::Failed => format::plain("誤り"),
            other => format::plain(plot::missing_words(*other)),
        };
        let sep = if k == 0 { "" } else { "・" };
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{sep}{}", part.as_str()));
    }
    out
}

fn shown(look: &PartLook) -> Shown {
    let all = |row| runs_of(row, ORDER.len(), false);
    let mut s = Shown {
        rows: [all(0), all(1)],
        of: ["72c8cbba", "7d381bbb"],
        changes: [Change::default(); 2],
        chosen: None,
        line: ShellText::EMPTY,
        mark: None,
    };
    let (line, _) = verdict(&s.rows);
    s.line = line;
    if look.trying {
        let n = usize::from(look.value & 0xF);
        let chosen = usize::from(look.value >> 4 & 0b11);
        if n > 0 {
            let measuring = look.state == ShellPartStateV1::Running;
            s.rows = [runs_of(0, n, measuring), runs_of(1, n, measuring)];
            let row = ORDER[n - 1].0;
            if measuring {
                s.line = format::text(format_args!(
                    "{}の {} 回目を測っています",
                    ["基準", "候補"][row],
                    s.rows[row].len()
                ));
                s.mark = None;
            } else {
                let since = plot::since(look);
                s.changes[row] = Change {
                    was_median: median(&runs_of(row, n - 1, false)),
                    since,
                    fresh: true,
                };
                let (line, mark) = verdict(&s.rows);
                s.line = line;
                s.mark = mark;
            }
        }
        if chosen > 0 {
            let lit = if usize::from(look.was >> 4 & 0b11) == chosen {
                1.0
            } else {
                look.value_out(TOUCH_MS)
            };
            s.chosen = Some((chosen - 1, lit));
            s.line = if chosen == 3 {
                format::plain("Mac　約 1.0〜1.2 秒（参考の値）")
            } else {
                readout(chosen - 1, &s.rows[chosen - 1])
            };
            s.mark = None;
        }
        return s;
    }
    match look.state {
        ShellPartStateV1::Hover => {
            s.chosen = Some((0, look.out(0, TOUCH_MS)));
            s.line = readout(0, &s.rows[0]);
            s.mark = None;
        }
        ShellPartStateV1::Running => {
            s.rows[1] = runs_of(1, ORDER.len(), true);
            s.line = format::plain("候補の 5 回目を測っています");
            s.mark = None;
        }
        ShellPartStateV1::Done => {
            s.changes[1] = Change {
                was_median: median(&runs_of(1, ORDER.len() - 1, false)),
                since: plot::since(look),
                fresh: true,
            };
            s.mark = verdict(&s.rows).1;
        }
        ShellPartStateV1::Failed => {
            s.of[1] = "1484b961";
            s.rows[1] = alloc::vec![Reading::Failed, Reading::Failed];
            s.line = format::plain("候補は 2 回ともフォームに届かず、比べられません");
            s.mark = Some(kit::Mark::Cross);
        }
        _ => {}
    }
    s
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let _ = plot::words(
            surface,
            body,
            body.x,
            body.y + scaled(&th, 6),
            th.text(12, th.ink_soft),
            TITLE,
        );
        if look.state == ShellPartStateV1::Disabled && !look.trying {
            plot::nothing(
                surface,
                ShellRect {
                    x: body.x,
                    y: body.y + scaled(&th, 18),
                    w: body.w,
                    h: body.h - scaled(&th, 20),
                },
                "値がありません",
                "複製した VM をまだ起動していません",
            );
            return;
        }
        let s = shown(look);
        let colors = [th.ink_soft, th.brand_low, th.ink_faint];
        let rows = [
            Row {
                name: "基準",
                of: s.of[0],
                runs: &s.rows[0],
                band: None,
                color: colors[0],
            },
            Row {
                name: "候補",
                of: s.of[1],
                runs: &s.rows[1],
                band: None,
                color: colors[1],
            },
            Row {
                name: "Mac",
                of: "参考",
                runs: &[],
                band: Some((1.0, 1.2)),
                color: colors[2],
            },
        ];
        draw_rows(
            surface,
            body,
            &rows,
            &SCALE,
            Some(2.75),
            &s.changes,
            s.chosen,
            look,
        );
        // The line under the rows.
        let cy = body.bottom() - scaled(&th, 7);
        let mut x = body.x;
        if let Some(mark) = s.mark {
            let size = scaled(&th, 10) as f32;
            let landing = s.changes.iter().any(|c| c.since.is_some());
            let drawn = if landing || look.state == ShellPartStateV1::Failed {
                kit::mark_drawn(look)
            } else {
                1.0
            };
            let color = if mark == kit::Mark::Check {
                th.ok
            } else {
                th.attention
            };
            kit::mark(
                surface,
                x as f32,
                cy as f32 - size / 2.0,
                size,
                mark,
                drawn,
                color,
            );
            x += size as i32 + scaled(&th, 5);
        }
        let failed_line = s.mark == Some(kit::Mark::Cross);
        let goal_w = plot::words_right(
            surface,
            body,
            body.right(),
            cy,
            plot::note(&th, th.ink_faint),
            "点線は目標 2.75",
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: body.w - goal_w - scaled(&th, 8),
                ..body
            },
            x,
            cy,
            plot::note(
                &th,
                if failed_line {
                    th.attention
                } else {
                    th.ink_soft
                },
            ),
            s.line.as_str(),
        );
        if look.trying {
            let mut one = *look;
            one.state = if look.state == ShellPartStateV1::Running {
                ShellPartStateV1::Running
            } else {
                ShellPartStateV1::Idle
            };
            let b = button_rect(&th, r);
            button::draw_button(
                surface,
                b,
                &one,
                ButtonLevel::Quiet,
                &NEXT,
                look.progress(0, MEASURE_MS),
                0,
            );
            let n = usize::from(look.value & 0xF);
            let s = format::text(format_args!("{} / 10 回", if n == 0 { 10 } else { n }));
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                b.y + b.h / 2,
                plot::digits(&th, 11, th.ink_faint),
                s.as_str(),
            );
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying && look.value_within(TOUCH_MS) {
        return true;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(BAR_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
        } else if look.since_ms >= MEASURE_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= MEASURE_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state != ShellPartStateV1::Running {
        out.push(button_rect(th, r));
    }
    let body = ShellRect { h: size(th).1, ..r };
    let (plot_r, row_h) = layout(th, body);
    for k in 0..3 {
        out.push(ShellRect {
            x: body.x,
            y: plot_r.y + row_h * k,
            w: body.w,
            h: row_h,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let measuring = look.state == ShellPartStateV1::Running;
    // The button is the first control while nothing is being measured.
    let (button, row) = if measuring {
        (false, Some(control))
    } else if control == 0 {
        (true, None)
    } else {
        (false, Some(control - 1))
    };
    let n = tried.value & 0xF;
    let chosen = tried.value >> 4 & 0b11;
    if button {
        let next = if n == 0 || n >= 10 { 1 } else { n + 1 };
        return Some(
            tried
                .valued(chosen << 4 | next, now_ms)
                .going(ShellPartStateV1::Running, now_ms),
        );
    }
    let row = u16::from(row?) + 1;
    let chosen = if chosen == row { 0 } else { row };
    Some(tried.valued(chosen << 4 | n, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "latency-range",
    group: ShellPartGroupV1::Charts,
    name: "遅れの幅",
    role: "基準と候補を交互に測った値の範囲と中央値を、行ごとに並べて比べる（複製した VM での比較）",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: BAR_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

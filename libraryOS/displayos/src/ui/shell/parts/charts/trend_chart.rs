//! trend-chart（推移）: values over runs as lines, two series told apart
//! by their line (solid, dashed), their marks (circle, diamond) and their
//! names, against a goal drawn as a dashed level. A run that could not be
//! measured is a cross under its place and breaks its line; a value past
//! the top of the scale is an arrow at the top with its number. A new run
//! draws each line on to its point; one being measured is a turning ring.
//! Pointed at, a run is lit and its values are written above the plot.
//!
//! The sample is measured (pkg-chromium, 2026-12-08): seconds from `codex
//! login` to the login form, the base image (`72c8cbba`) and the candidate
//! (`7d381bbb`) run one after the other in a cloned VM; the base's third
//! run ended in a browser error, its fourth took 8.57 s.

extern crate alloc;

use alloc::vec::Vec;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STROKE_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Dash, Key, Marker, Reading, Scale};

/// One series: its name and how it is drawn.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Series<'a> {
    pub name: &'a str,
    pub dash: Dash,
    pub marker: Marker,
}

/// How a chart shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct View {
    /// How strongly each series shows (0.0 hidden, 1.0 shown).
    pub shown: [f32; 2],
    /// The run pointed at, and how far its light has come.
    pub cursor: Option<(usize, f32)>,
    /// The newest run coming in, `since` ago.
    pub arriving: Option<u64>,
    /// The newest run has just come: its values are written by its points.
    pub fresh: bool,
}

/// The colors of the two series.
pub(in super::super) fn colors(th: &ShellThemeV1) -> [Rgb; 2] {
    [th.ink_soft, th.brand_low]
}

/// The plot of `r`: where the lines are drawn.
fn plot_rect(th: &ShellThemeV1, r: ShellRect, scale: &Scale) -> ShellRect {
    let labels_w = plot::y_labels_w(th, scale);
    ShellRect {
        x: r.x + labels_w,
        y: r.y + scaled(th, 36),
        w: r.w - labels_w - scaled(th, 30),
        h: scaled(th, 62),
    }
}

/// Where run `k` of `n` stands across the plot.
fn run_x(th: &ShellThemeV1, plot_r: ShellRect, k: usize, n: usize) -> f32 {
    let pad = scaled(th, 10) as f32;
    plot_r.x as f32 + pad + (plot_r.w as f32 - pad * 2.0) * k as f32 / (n.max(2) - 1) as f32
}

/// The chart in `r`: `title`, the two `series` of `runs` on `scale`, the
/// `goal`, and `line` written above the plot.
pub(in super::super) fn draw_trend(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    series: &[Series<'_>; 2],
    runs: &[[Reading; 2]],
    scale: &Scale,
    goal: Option<f32>,
    view: &View,
    line: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let palette = colors(&th);
    // The legend at the right of the title.
    let mut x = r.right();
    let mut spans = [(0, 0); 2];
    for s in (0..2).rev() {
        let key = Key::Line(series[s].dash, series[s].marker);
        let w = plot::entry_w(&th, key, series[s].name);
        x -= w;
        spans[s] = (x, w);
        x -= scaled(&th, 12);
    }
    let cy = r.y + scaled(&th, 8);
    let _ = plot::words(
        surface,
        ShellRect { w: x - r.x, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    for s in 0..2 {
        let key = Key::Line(series[s].dash, series[s].marker);
        let _ = plot::entry(
            surface,
            r,
            spans[s].0,
            cy,
            key,
            palette[s],
            series[s].name,
            ground,
            0.35 + 0.65 * view.shown[s],
        );
    }
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.y + scaled(&th, 24),
        plot::note(&th, th.ink_faint),
        line,
    );
    // The scale, the runs' numbers and the goal.
    let plot_r = plot_rect(&th, r, scale);
    plot::y_axis(surface, r, plot_r, scale, "", true);
    let n = runs.len();
    let digits = plot::digits(&th, 11, th.ink_faint);
    for k in 0..n {
        let s = format::text(format_args!("{}", k + 1));
        let _ = plot::words_mid(
            surface,
            r,
            libm::roundf(run_x(&th, plot_r, k, n)) as i32,
            plot_r.bottom() + scaled(&th, 9),
            digits,
            s.as_str(),
        );
    }
    let _ = plot::words(
        surface,
        r,
        plot_r.right() + scaled(&th, 4),
        plot_r.bottom() + scaled(&th, 9),
        plot::note(&th, th.ink_faint),
        "回",
    );
    if let Some(goal) = goal {
        let y = libm::roundf(scale.at(goal, (plot_r.bottom() - 1) as f32, plot_r.y as f32)) as i32;
        plot::hdash(
            surface,
            plot_r.x,
            plot_r.right(),
            y,
            th.ink_soft,
            190,
            scaled(&th, 4),
            scaled(&th, 3),
        );
        let _ = plot::words(
            surface,
            r,
            plot_r.right() + scaled(&th, 4),
            y,
            plot::note(&th, th.ink_faint),
            "目標",
        );
    }
    // The run pointed at.
    if let Some((k, lit)) = view.cursor.filter(|(k, _)| *k < n) {
        let x = libm::roundf(run_x(&th, plot_r, k, n)) as i32;
        plot::vrule(
            surface,
            x,
            plot_r.y,
            plot_r.bottom(),
            look.live,
            (150.0 * lit) as u8,
        );
    }
    let y_of = |v: f32| scale.at(v, (plot_r.bottom() - 1) as f32, plot_r.y as f32);
    let t = view
        .arriving
        .map(|t| ease_out(super::super::motion::progress(t, STROKE_MS)));
    for s in 0..2 {
        let strength = view.shown[s];
        if strength <= 0.0 {
            continue;
        }
        let color = kit::faded(ground, palette[s], strength);
        let points: Vec<Option<(f32, f32)>> = runs
            .iter()
            .enumerate()
            .map(|(k, run)| run[s].value().map(|v| (run_x(&th, plot_r, k, n), y_of(v))))
            .collect();
        plot::clipped(surface, kit::grown(plot_r, 1), |surface, by| {
            let upto = if t.is_some() { n.saturating_sub(1) } else { n };
            plot::line(
                surface,
                &plot::moved(&points[..upto], by),
                1.0,
                1.7,
                color,
                255,
                series[s].dash,
            );
            if let (Some(t), true) = (t, n >= 2) {
                if let (Some(a), Some(b)) = (points[n - 2], points[n - 1]) {
                    let end = (plot::lerp(a.0, b.0, t), plot::lerp(a.1, b.1, t));
                    let _ = plot::stroke_dashed(
                        surface,
                        plot::at(a, by),
                        plot::at(end, by),
                        1.7,
                        color,
                        255,
                        series[s].dash,
                        0.0,
                    );
                }
            }
        });
        for (k, run) in runs.iter().enumerate() {
            let x = run_x(&th, plot_r, k, n);
            let lit = view.cursor.filter(|(c, _)| *c == k).map_or(0.0, |(_, l)| l);
            let size = scaled(&th, 6) as f32 + 2.0 * lit;
            let newest = k + 1 == n;
            let grow = match (newest, view.arriving) {
                (true, Some(a)) => ease_spring(super::super::motion::progress(
                    a.saturating_sub(STROKE_MS * 2 / 3),
                    STROKE_MS,
                )),
                _ => 1.0,
            };
            match run[s] {
                Reading::Value(v) if v > scale.hi => {
                    // Past the top: an arrow at the top, and the number.
                    plot::beyond(
                        surface,
                        x,
                        plot_r.y as f32 + 1.0,
                        scaled(&th, 7) as f32 * grow.min(1.0),
                        true,
                        color,
                    );
                    let s = plot::number(f64::from(v), 2);
                    let _ = plot::words(
                        surface,
                        r,
                        libm::roundf(x) as i32 + scaled(&th, 6),
                        plot_r.y + scaled(&th, 4),
                        plot::digits(&th, 11, color),
                        s.as_str(),
                    );
                }
                Reading::Value(v) => {
                    plot::marker(
                        surface,
                        series[s].marker,
                        x,
                        y_of(v),
                        size,
                        color,
                        false,
                        ground,
                        grow,
                    );
                    if newest && view.fresh {
                        let text = plot::number(f64::from(v), 2);
                        let style = plot::digits(
                            &th,
                            11,
                            kit::faded(ground, palette[s], grow.clamp(0.0, 1.0)),
                        );
                        // Beside its point, on the side with room.
                        let w = paint::measure(text.as_str(), style);
                        let gap = scaled(&th, 7);
                        let px = libm::roundf(x) as i32;
                        let lx = if px + gap + w <= plot_r.right() {
                            px + gap
                        } else {
                            px - gap - w
                        };
                        let _ = plot::words(
                            surface,
                            r,
                            lx,
                            libm::roundf(y_of(v)) as i32 - scaled(&th, 7),
                            style,
                            text.as_str(),
                        );
                    }
                }
                other => {
                    let size = scaled(&th, 10) as f32;
                    let dx = if s == 0 { -size * 0.6 } else { size * 0.6 };
                    let both_missing = run.iter().all(|r| r.value().is_none());
                    let x = if both_missing { x + dx } else { x };
                    let drawn = if newest && view.arriving.is_none() {
                        kit::mark_drawn(look)
                    } else {
                        1.0
                    };
                    plot::missing(
                        surface,
                        other,
                        x,
                        (plot_r.bottom() - scaled(&th, 6)) as f32,
                        size,
                        look,
                        drawn,
                    );
                }
            }
        }
    }
}

/// What is written above the plot for run `k`.
pub(in super::super) fn readout(
    series: &[Series<'_>; 2],
    k: usize,
    run: &[Reading; 2],
    unit: &str,
) -> ShellText {
    let mut out = format::text(format_args!("{} 回目", k + 1));
    for s in 0..2 {
        let part = match run[s] {
            Reading::Value(v) if v > SCALE.hi => format::text(format_args!(
                "　{} {} {}（目盛りの外）",
                series[s].name,
                plot::number(f64::from(v), 2).as_str(),
                unit
            )),
            Reading::Value(v) => format::text(format_args!(
                "　{} {} {}",
                series[s].name,
                plot::number(f64::from(v), 2).as_str(),
                unit
            )),
            other => format::text(format_args!(
                "　{} {}",
                series[s].name,
                plot::missing_words(other)
            )),
        };
        let _ = core::fmt::Write::write_str(&mut out, part.as_str());
    }
    out
}

// ---- the sample -------------------------------------------------------------------

const SERIES: [Series<'static>; 2] = [
    Series {
        name: "基準",
        dash: Dash::Solid,
        marker: Marker::Circle,
    },
    Series {
        name: "候補",
        dash: Dash::Dashed,
        marker: Marker::Diamond,
    },
];

/// The runs, measured (pkg-chromium): base, candidate.
const RUNS: [[Reading; 2]; 5] = [
    [Reading::Value(2.79), Reading::Value(2.92)],
    [Reading::Value(2.58), Reading::Value(2.85)],
    [Reading::Failed, Reading::Value(2.44)],
    [Reading::Value(8.57), Reading::Value(2.44)],
    [Reading::Value(2.77), Reading::Value(2.52)],
];

const SCALE: Scale = Scale::new(2.2, 3.0, 0.2);
const TITLE: &str = "codex login からフォームまで（秒）";
const NOTE: &str = "複製した VM で、基準と候補を交互に測った";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116))
}

/// The value of the sample to try: the run pointed at (0 for none) and
/// which series are hidden.
const CURSOR: u16 = 0b111;
const HIDE_BASE: u16 = 1 << 3;
const HIDE_CANDIDATE: u16 = 1 << 4;

fn hidden(value: u16, s: usize) -> bool {
    value & if s == 0 { HIDE_BASE } else { HIDE_CANDIDATE } != 0
}

fn view_of(look: &PartLook) -> (View, ShellText, [[Reading; 2]; 5]) {
    let mut runs = RUNS;
    let mut view = View {
        shown: [1.0, 1.0],
        cursor: None,
        arriving: None,
        fresh: false,
    };
    let mut line = format::plain(NOTE);
    if look.trying {
        let t = look.value_out(MOVE_MS);
        for s in 0..2 {
            let (now, was) = (hidden(look.value, s), hidden(look.was, s));
            let a = if was { 0.0 } else { 1.0 };
            let b = if now { 0.0 } else { 1.0 };
            view.shown[s] = plot::lerp(a, b, t);
        }
        let k = usize::from(look.value & CURSOR);
        if k > 0 {
            let lit = if usize::from(look.was & CURSOR) == k {
                1.0
            } else {
                look.value_out(TOUCH_MS)
            };
            view.cursor = Some((k - 1, lit));
            line = readout(&SERIES, k - 1, &RUNS[k - 1], "秒");
        }
        return (view, line, runs);
    }
    match look.state {
        ShellPartStateV1::Hover => {
            view.cursor = Some((3, look.out(0, TOUCH_MS)));
            line = readout(&SERIES, 3, &RUNS[3], "秒");
        }
        ShellPartStateV1::Running => {
            runs[4] = [Reading::Pending, Reading::Pending];
            line = format::plain("5 回目を測っています");
        }
        ShellPartStateV1::Done => {
            view.arriving = plot::since(look);
            view.fresh = true;
            line = format::plain("5 回目が届きました");
        }
        ShellPartStateV1::Failed => {
            runs[4] = [Reading::Failed, Reading::Failed];
            line = format::plain("5 回目は、ゲストに接続できず測れませんでした");
        }
        _ => {}
    }
    (view, line, runs)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        if look.state == ShellPartStateV1::Disabled && !look.trying {
            let _ = plot::words(
                surface,
                r,
                r.x,
                r.y + scaled(&th, 8),
                th.text(12, th.ink_soft),
                TITLE,
            );
            plot::nothing(
                surface,
                ShellRect {
                    x: r.x,
                    y: r.y + scaled(&th, 22),
                    w: r.w,
                    h: r.h - scaled(&th, 24),
                },
                "値がありません",
                "複製した VM をまだ起動していません",
            );
            return;
        }
        let (view, line, runs) = view_of(look);
        draw_trend(
            surface,
            r,
            TITLE,
            &SERIES,
            &runs,
            &SCALE,
            Some(2.75),
            &view,
            line.as_str(),
            look,
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(STROKE_MS * 2 / 3 + STROKE_MS),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    // The legend's entries, which hide and show their series.
    let cy = r.y + scaled(th, 8);
    let mut x = r.right();
    let mut spans = [(0, 0); 2];
    for s in (0..2).rev() {
        let w = plot::entry_w(
            th,
            Key::Line(SERIES[s].dash, SERIES[s].marker),
            SERIES[s].name,
        );
        x -= w;
        spans[s] = (x, w);
        x -= scaled(th, 12);
    }
    let h = scaled(th, 16);
    for (x, w) in spans {
        let x0 = (x - scaled(th, 3)).max(r.x);
        let y0 = (cy - h / 2).max(r.y);
        out.push(ShellRect {
            x: x0,
            y: y0,
            w: (x + w + scaled(th, 3)).min(r.right()) - x0,
            h: h.min(r.bottom() - y0),
        });
    }
    // Each run's column.
    let plot_r = plot_rect(th, r, &SCALE);
    let n = RUNS.len();
    let step = (run_x(th, plot_r, 1, n) - run_x(th, plot_r, 0, n)) as i32;
    for k in 0..n {
        let x = libm::roundf(run_x(th, plot_r, k, n)) as i32;
        out.push(ShellRect {
            x: (x - step / 2).max(plot_r.x),
            y: plot_r.y,
            w: step.min(plot_r.right() - (x - step / 2).max(plot_r.x)),
            h: plot_r.h + scaled(th, 14),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let next = match control {
        0 => v ^ HIDE_BASE,
        1 => v ^ HIDE_CANDIDATE,
        c => {
            let k = u16::from(c) - 1;
            if v & CURSOR == k {
                v & !CURSOR
            } else {
                (v & !CURSOR) | k
            }
        }
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "trend-chart",
    group: ShellPartGroupV1::Charts,
    name: "推移",
    role: "値の推移を線で見せる。基準と候補を線の形と印で分け、目標の線、測れなかった回、目盛りの外の値を描き分ける",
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
    play_ms: STROKE_MS * 2 + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

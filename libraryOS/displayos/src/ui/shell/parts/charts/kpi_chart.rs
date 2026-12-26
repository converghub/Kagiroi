//! kpi-chart（要の数値）: one number that matters, how it stands against
//! the one before it, the goal and the base it is compared with, and the
//! runs it came from as a short line. A new run's value rolls into the
//! number while the line reaches out to its point; a run being measured
//! shows a turning ring where its point will be, one that could not be
//! measured a cross.
//!
//! The sample is measured (pkg-chromium, 2026-12-08): the seconds from
//! `codex login` to the official login form, five runs of the candidate
//! image in the order they were run; the base's median 2.78 s comes from
//! the base image's runs alternated with them. The goal, 2.75 s, is the
//! user's.

extern crate alloc;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{STROKE_MS, TICKER_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Dash, Marker, Reading, Scale};

/// A measure and its runs.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Kpi<'a> {
    pub label: &'a str,
    pub unit: &'a str,
    pub decimals: u8,
    /// The runs, oldest first; a run not measured yet is `Pending`.
    pub runs: &'a [Reading],
    pub goal: Option<f32>,
    pub base: Option<f32>,
    /// True when less is better (a time).
    pub lower_is_better: bool,
    pub scale: Scale,
}

/// How the newest run comes in: from nothing (`since` ago), or at rest.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Arrival {
    pub since: Option<u64>,
    /// The newest run has just come: its value is written by its point.
    pub fresh: bool,
}

/// The number at the left and the runs at the right, in `r`.
pub(in super::super) fn draw_kpi(
    surface: &mut Surface<'_>,
    r: ShellRect,
    kpi: &Kpi<'_>,
    arrival: Arrival,
    why: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let row = |k: usize| r.y + scaled(&th, [8, 34, 58, 74, 90][k]);
    let _ = plot::words(surface, r, r.x, row(0), th.text(12, th.ink_soft), kpi.label);
    let left = ShellRect {
        w: scaled(&th, 132),
        ..r
    };
    let n = kpi.runs.len();
    let newest = kpi.runs.last().copied().unwrap_or(Reading::Absent);
    let before = kpi.runs[..n.saturating_sub(1)]
        .iter()
        .rev()
        .find_map(|run| run.value());
    // The number, rolling in from the one before it.
    let big = plot::digits(&th, 22, th.ink);
    match newest {
        Reading::Value(v) => {
            let new = plot::number(f64::from(v), kpi.decimals);
            let old = match (arrival.since, before) {
                (Some(_), Some(b)) => plot::number(f64::from(b), kpi.decimals),
                _ => ShellText::EMPTY,
            };
            let cols = new.as_str().len().max(old.as_str().len());
            let w = paint::measure("0", big) * cols as i32;
            kit::ticker(
                surface,
                r.x + w,
                plot::top(&th, row(1), 22),
                big,
                old.as_str(),
                new.as_str(),
                cols,
                arrival.since,
                TICKER_MS,
            );
            let _ = plot::words(
                surface,
                left,
                r.x + w + scaled(&th, 4),
                row(1) + scaled(&th, 3),
                th.text(12, th.ink_faint),
                kpi.unit,
            );
            // Against the run before, the goal and the base.
            let note = plot::note(&th, th.ink_soft);
            if let Some(b) = before {
                let s = format::text(format_args!(
                    "前の回より {}",
                    plot::signed(f64::from(v - b), kpi.decimals).as_str()
                ));
                let _ = plot::words(surface, left, r.x, row(2), note, s.as_str());
            } else {
                let _ = plot::words(
                    surface,
                    left,
                    r.x,
                    row(2),
                    plot::note(&th, th.ink_faint),
                    "最初の回",
                );
            }
            if let Some(goal) = kpi.goal {
                let better = if kpi.lower_is_better {
                    v <= goal
                } else {
                    v >= goal
                };
                let gap = plot::number(f64::from(libm::fabsf(goal - v)), kpi.decimals);
                let s = if better {
                    format::text(format_args!("目標より {} 速い", gap.as_str()))
                } else {
                    format::text(format_args!("目標より {} 遅い", gap.as_str()))
                };
                let size = scaled(&th, 10) as f32;
                let drawn = if arrival.since.is_some() {
                    kit::mark_drawn(look)
                } else {
                    1.0
                };
                let (mark, color) = if better {
                    (kit::Mark::Check, th.ok)
                } else {
                    (kit::Mark::Cross, th.attention)
                };
                kit::mark(
                    surface,
                    r.x as f32,
                    row(3) as f32 - size / 2.0,
                    size,
                    mark,
                    drawn,
                    color,
                );
                let _ = plot::words(
                    surface,
                    left,
                    r.x + size as i32 + scaled(&th, 4),
                    row(3),
                    plot::note(&th, if better { th.ink_soft } else { th.attention }),
                    s.as_str(),
                );
            }
        }
        other => {
            let size = scaled(&th, 14) as f32;
            plot::missing(
                surface,
                other,
                r.x as f32 + size / 2.0,
                row(1) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            let _ = plot::words(
                surface,
                left,
                r.x + size as i32 + scaled(&th, 7),
                row(1),
                plot::note(&th, th.ink_soft),
                why,
            );
            if let Some(b) = before {
                let s = format::text(format_args!(
                    "前の回 {} {}",
                    plot::number(f64::from(b), kpi.decimals).as_str(),
                    kpi.unit
                ));
                let _ = plot::words(
                    surface,
                    left,
                    r.x,
                    row(2),
                    plot::note(&th, th.ink_faint),
                    s.as_str(),
                );
            }
        }
    }
    if let Some(base) = kpi.base {
        let s = format::text(format_args!(
            "基準の中央値 {} {}",
            plot::number(f64::from(base), kpi.decimals).as_str(),
            kpi.unit
        ));
        let _ = plot::words(
            surface,
            left,
            r.x,
            row(4),
            plot::note(&th, th.ink_faint),
            s.as_str(),
        );
    }
    // The runs.
    let scale = kpi.scale;
    let labels_w = plot::y_labels_w(&th, &scale);
    let plot_r = ShellRect {
        x: r.x + scaled(&th, 140) + labels_w,
        y: r.y + scaled(&th, 26),
        w: r.w - scaled(&th, 140) - labels_w - scaled(&th, 26),
        h: scaled(&th, 52),
    };
    plot::y_axis(surface, r, plot_r, &scale, kpi.unit, true);
    let slots = n.max(2);
    let pad = scaled(&th, 8) as f32;
    let x_of = |k: usize| {
        plot_r.x as f32 + pad + (plot_r.w as f32 - pad * 2.0) * k as f32 / (slots - 1) as f32
    };
    let y_of = |v: f32| scale.at(v, (plot_r.bottom() - 1) as f32, plot_r.y as f32);
    // The run numbers under the plot.
    let labels = plot::digits(&th, 11, th.ink_faint);
    for k in 0..n {
        let s = format::text(format_args!("{}", k + 1));
        let _ = plot::words_mid(
            surface,
            r,
            libm::roundf(x_of(k)) as i32,
            plot_r.bottom() + scaled(&th, 9),
            labels,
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
    if let Some(goal) = kpi.goal {
        let y = libm::roundf(y_of(goal)) as i32;
        plot::hdash(
            surface,
            plot_r.x,
            plot_r.right(),
            y,
            th.ink_soft,
            200,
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
    let color = series(&th);
    let arriving = arrival
        .since
        .map(|t| ease_out(super::super::motion::progress(t, STROKE_MS)));
    let points: alloc::vec::Vec<Option<(f32, f32)>> = kpi
        .runs
        .iter()
        .enumerate()
        .map(|(k, run)| run.value().map(|v| (x_of(k), y_of(v))))
        .collect();
    // The line to every point but the newest, then to the newest as far as
    // it has come.
    plot::clipped(surface, kit::grown(plot_r, 2), |surface, by| {
        if n >= 2 {
            plot::line(
                surface,
                &plot::moved(&points[..n - 1], by),
                1.0,
                1.8,
                color,
                255,
                Dash::Solid,
            );
            if let (Some(a), Some(b)) = (points[n - 2], points[n - 1]) {
                let t = arriving.unwrap_or(1.0);
                let end = (plot::lerp(a.0, b.0, t), plot::lerp(a.1, b.1, t));
                paint::line(surface, plot::at(a, by), plot::at(end, by), 1.8, color, 255);
            }
        }
    });
    for (k, run) in kpi.runs.iter().enumerate() {
        let x = x_of(k);
        match run {
            Reading::Value(v) => {
                let newest = k + 1 == n;
                let grow = match (newest, arrival.since) {
                    (true, Some(t)) => ease_spring(super::super::motion::progress(
                        t.saturating_sub(STROKE_MS * 2 / 3),
                        STROKE_MS,
                    )),
                    _ => 1.0,
                };
                let size = scaled(&th, if newest { 8 } else { 6 }) as f32;
                plot::marker(
                    surface,
                    Marker::Circle,
                    x,
                    y_of(*v),
                    size,
                    color,
                    newest,
                    look.ground,
                    grow,
                );
                if newest && arrival.fresh {
                    let s = plot::number(f64::from(*v), kpi.decimals);
                    let style = plot::digits(
                        &th,
                        11,
                        kit::faded(look.ground, th.ink, grow.clamp(0.0, 1.0)),
                    );
                    let w = paint::measure(s.as_str(), style);
                    // Beside its point, on the side with room.
                    let gap = scaled(&th, 7);
                    let px = libm::roundf(x) as i32;
                    let lx = if px + gap + w <= plot_r.right() {
                        px + gap
                    } else {
                        px - gap - w
                    };
                    let ly = libm::roundf(y_of(*v)) as i32 - scaled(&th, 8);
                    let _ = plot::words(surface, r, lx, ly, style, s.as_str());
                }
            }
            other => {
                let size = scaled(&th, 11) as f32;
                let cy = (plot_r.bottom() - scaled(&th, 7)) as f32;
                plot::missing(surface, *other, x, cy, size, look, kit::mark_drawn(look));
            }
        }
    }
}

/// The color of the runs.
fn series(th: &ShellThemeV1) -> Rgb {
    th.brand_low
}

// ---- the sample -------------------------------------------------------------------

/// The candidate's runs (`7d381bbb`), in the order they were run.
const RUNS: [f32; 5] = [2.92, 2.85, 2.44, 2.44, 2.52];

const SCALE: Scale = Scale::new(2.0, 3.0, 0.5);

fn kpi(runs: &[Reading]) -> Kpi<'_> {
    Kpi {
        label: "codex login からフォームまで",
        unit: "秒",
        decimals: 2,
        runs,
        goal: Some(2.75),
        base: Some(2.78),
        lower_is_better: true,
        scale: SCALE,
    }
}

/// How long the sample measures a run.
const MEASURE_MS: u64 = 900;

const NEXT: Words<'static> = Words {
    ready: "次の回を測る",
    working: "測っています",
    done: "次の回を測る",
    failed: "次の回を測る",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 98))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 98) + scaled(th, 30))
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

/// The runs shown in `look`, and how the newest comes in.
fn shown(look: &PartLook) -> ([Reading; 5], usize, Arrival, &'static str) {
    let all = RUNS.map(Reading::Value);
    if look.trying {
        // `value` runs measured; while the newest is measured it is pending.
        let k = usize::from(look.value);
        if k == 0 {
            return (
                all,
                5,
                Arrival {
                    since: None,
                    fresh: false,
                },
                "",
            );
        }
        let mut runs = all;
        let arrival = match look.state {
            ShellPartStateV1::Running => {
                runs[k - 1] = Reading::Pending;
                Arrival {
                    since: None,
                    fresh: false,
                }
            }
            _ => Arrival {
                since: plot::since(look),
                fresh: true,
            },
        };
        return (runs, k, arrival, "測っています");
    }
    match look.state {
        ShellPartStateV1::Running => {
            let mut runs = all;
            runs[4] = Reading::Pending;
            (
                runs,
                5,
                Arrival {
                    since: None,
                    fresh: false,
                },
                "5 回目を測っています",
            )
        }
        ShellPartStateV1::Done => (
            all,
            5,
            Arrival {
                since: plot::since(look),
                fresh: true,
            },
            "",
        ),
        ShellPartStateV1::Failed => {
            let mut runs = all;
            runs[4] = Reading::Failed;
            (
                runs,
                5,
                Arrival {
                    since: None,
                    fresh: false,
                },
                "5 回目はフォームに届かず",
            )
        }
        ShellPartStateV1::Disabled => (
            [Reading::Absent; 5],
            0,
            Arrival {
                since: None,
                fresh: false,
            },
            "まだ測っていません",
        ),
        _ => (
            all,
            5,
            Arrival {
                since: None,
                fresh: false,
            },
            "",
        ),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let (runs, n, arrival, why) = shown(look);
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        if n == 0 {
            let _ = plot::words(
                surface,
                body,
                body.x,
                body.y + scaled(&th, 8),
                th.text(12, th.ink_soft),
                "codex login からフォームまで",
            );
            plot::nothing(
                surface,
                ShellRect {
                    x: body.x,
                    y: body.y + scaled(&th, 22),
                    w: body.w,
                    h: body.h - scaled(&th, 24),
                },
                "値がありません",
                why,
            );
        } else {
            draw_kpi(surface, body, &kpi(&runs[..n]), arrival, why, look);
        }
        if look.trying {
            let mut one = *look;
            one.state = if look.state == ShellPartStateV1::Running {
                ShellPartStateV1::Running
            } else {
                ShellPartStateV1::Idle
            };
            one.since_ms = look.since_ms;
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
            let s = format::text(format_args!(
                "{} / 5 回",
                if look.value == 0 { 5 } else { look.value }
            ));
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

/// How long a new run takes to come in whole.
const ARRIVE_MS: u64 = TICKER_MS + 4 * super::super::super::motion::STAGGER_MS;

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(ARRIVE_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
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
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if try_look(tried, now_ms).state == ShellPartStateV1::Running {
        return None;
    }
    let next = if tried.value == 0 || tried.value >= 5 {
        1
    } else {
        tried.value + 1
    };
    Some(
        tried
            .valued(next, now_ms)
            .going(ShellPartStateV1::Running, now_ms),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "kpi-chart",
    group: ShellPartGroupV1::Charts,
    name: "要の数値",
    role: "一つの数値と、前の回・目標・基準との差、短い推移を一枚で見せる（codex login からフォームまでの秒数）",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: ARRIVE_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

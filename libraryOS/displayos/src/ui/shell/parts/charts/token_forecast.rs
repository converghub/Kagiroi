//! token-forecast（トークンの見込み）: what a night's work has used so far,
//! report by report, as a line on a scale of tokens across the night, and
//! where it will meet the budget if it goes on at the same pace: a dashed
//! line from now to the budget, and the time it meets it. The pace is
//! taken over a span the person chooses; choosing another swings the
//! dashed line to its new end on a spring. A new report draws the line on
//! to its point; while one is awaited a ring turns where it will be; one
//! that did not come is a cross, and no forecast is drawn from it.
//!
//! The values are given by Claude Code; the part draws them and the
//! arithmetic of the pace. The sample is an example.

extern crate alloc;

use alloc::vec::Vec;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, STROKE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Dash, Key, Marker, Reading, Scale};

/// When the budget is met at `pace` (tokens an hour) from `used` at hour
/// `now`; `None` when it is not met by `end`.
pub(in super::super) fn meets(
    budget: f32,
    used: f32,
    now: f32,
    pace: f32,
    end: f32,
) -> Option<f32> {
    if pace <= 0.0 {
        return None;
    }
    let at = now + (budget - used) / pace;
    (at <= end).then_some(at)
}

/// The clock time of hour `h` after 22:00, as "04:07".
pub(in super::super) fn clock(h: f32) -> ShellText {
    let minutes = libm::roundf(h * 60.0) as u32 + 22 * 60;
    format::text(format_args!("{:02}:{:02}", minutes / 60 % 24, minutes % 60))
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, scale: &Scale) -> ShellRect {
    let labels_w = plot::y_labels_w(th, scale);
    ShellRect {
        x: r.x + labels_w,
        y: r.y + scaled(th, 22),
        w: r.w - labels_w - scaled(th, 10),
        h: scaled(th, 62),
    }
}

/// Where a forecast ends: the hour and the tokens, and whether that is the
/// budget met (else the end of the night).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct End {
    pub hour: f32,
    pub tokens: f32,
    pub met: bool,
}

/// The night in `r`: `reports` (hour, tokens) so far, the next one
/// (`Pending`, `Failed` or arriving `since` ago), the forecast's end moving
/// from `was_end` to `end`.
pub(in super::super) fn draw_night(
    surface: &mut Surface<'_>,
    r: ShellRect,
    reports: &[(f32, f32)],
    next: Option<(f32, Reading)>,
    arriving: Option<u64>,
    end: End,
    was_end: Option<(End, u64)>,
    budget: f32,
    scale: &Scale,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let color = th.brand_low;
    let cy = r.y + scaled(&th, 7);
    let keys = [
        (Key::Line(Dash::Solid, Marker::Circle), "使った量"),
        (Key::Stroke(Dash::Dashed), "見込み"),
    ];
    let mut x = r.right();
    for (key, name) in keys.iter().rev() {
        x -= plot::entry_w(&th, *key, name);
        let _ = plot::entry(surface, r, x, cy, *key, color, name, ground, 1.0);
        x -= scaled(&th, 12);
    }
    let _ = plot::words(
        surface,
        ShellRect { w: x - r.x, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        "使った量（百万トークン）",
    );
    let plot_r = plot_rect(&th, r, scale);
    plot::y_axis(surface, r, plot_r, scale, "", true);
    let night = NIGHT;
    let x_of = |h: f32| plot_r.x as f32 + (plot_r.w - 1) as f32 * (h / night).clamp(0.0, 1.0);
    let y_of = |t: f32| scale.at(t / 1e6, (plot_r.bottom() - 1) as f32, plot_r.y as f32);
    for (h, name) in [
        (0.0, "22 時"),
        (2.0, "0 時"),
        (4.0, "2 時"),
        (6.0, "4 時"),
        (8.0, "6 時"),
    ] {
        let xh = libm::roundf(x_of(h)) as i32;
        plot::vrule(
            surface,
            xh,
            plot_r.y,
            plot_r.bottom(),
            th.line,
            plot::grid_alpha(&th),
        );
        let w = paint_w(&th, name);
        let lx = (xh - w / 2).clamp(r.x, r.right() - w);
        let _ = plot::words(
            surface,
            r,
            lx,
            plot_r.bottom() + scaled(&th, 8),
            plot::note(&th, th.ink_faint),
            name,
        );
    }
    // The budget across the night.
    let by = libm::roundf(y_of(budget)) as i32;
    plot::hrule(surface, plot_r.x, plot_r.right(), by, th.ink, 200);
    // What was used, report by report, and the one arriving.
    let mut points: Vec<Option<(f32, f32)>> = reports
        .iter()
        .map(|(h, t)| Some((x_of(*h), y_of(*t))))
        .collect();
    let t = arriving.map_or(1.0, |a| {
        ease_out(super::super::motion::progress(a, STROKE_MS))
    });
    if let Some((h, Reading::Value(v))) = next {
        points.push(Some((x_of(h), y_of(v))));
    }
    let n = points.len();
    let upto = if arriving.is_some() { n - 1 } else { n };
    plot::line(surface, &points[..upto], 1.0, 1.7, color, 255, Dash::Solid);
    if arriving.is_some() && n >= 2 {
        if let (Some(a), Some(b)) = (points[n - 2], points[n - 1]) {
            plot::line(
                surface,
                &[
                    Some(a),
                    Some((plot::lerp(a.0, b.0, t), plot::lerp(a.1, b.1, t))),
                ],
                1.0,
                1.7,
                color,
                255,
                Dash::Solid,
            );
        }
    }
    for p in points.iter().flatten() {
        plot::marker(
            surface,
            Marker::Circle,
            p.0,
            p.1,
            scaled(&th, 5) as f32,
            color,
            false,
            ground,
            1.0,
        );
    }
    let last = points.iter().flatten().last().copied();
    // Now.
    if let Some((lx, _)) = last {
        plot::vdash(
            surface,
            libm::roundf(lx) as i32,
            plot_r.y,
            plot_r.bottom(),
            th.ink_soft,
            150,
            2,
            3,
        );
    }
    match next {
        Some((h, other)) if other.value().is_none() => {
            let size = scaled(&th, 11) as f32;
            plot::missing(
                surface,
                other,
                x_of(h),
                (plot_r.bottom() - scaled(&th, 8)) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
        }
        _ => {}
    }
    // The forecast: from the last report to where it meets the budget.
    let failed = matches!(next, Some((_, Reading::Failed)));
    if let (Some((lx, ly)), false) = (last, failed) {
        let swing = was_end.map_or(1.0, |(_, s)| plot::bar_t(Some(s)));
        let (ex, ey) = match was_end {
            Some((w, _)) => (
                plot::lerp(x_of(w.hour), x_of(end.hour), swing),
                plot::lerp(y_of(w.tokens), y_of(end.tokens), swing),
            ),
            None => (x_of(end.hour), y_of(end.tokens)),
        };
        let reveal = if arriving.is_some() { t } else { 1.0 };
        plot::line(
            surface,
            &[
                Some((lx, ly)),
                Some((plot::lerp(lx, ex, reveal), plot::lerp(ly, ey, reveal))),
            ],
            1.0,
            1.6,
            color,
            255,
            Dash::Dashed,
        );
        if end.met {
            plot::marker(
                surface,
                Marker::Diamond,
                ex,
                ey,
                scaled(&th, 8) as f32 * reveal,
                color,
                true,
                ground,
                1.0,
            );
            plot::vdash(
                surface,
                libm::roundf(ex) as i32,
                libm::roundf(ey) as i32 + scaled(&th, 4),
                plot_r.bottom(),
                color,
                160,
                2,
                3,
            );
        }
    }
}

fn paint_w(th: &ShellThemeV1, s: &str) -> i32 {
    super::super::super::paint::measure(s, plot::note(th, [0; 3]))
}

// ---- the sample -------------------------------------------------------------------

const BUDGET: f32 = 2_000_000.0;

/// The reports so far (hours after 22:00, tokens), an example.
const REPORTS: [(f32, f32); 9] = [
    (0.0, 0.0),
    (0.5, 90_000.0),
    (1.0, 210_000.0),
    (1.5, 330_000.0),
    (2.0, 520_000.0),
    (2.5, 690_000.0),
    (3.0, 820_000.0),
    (3.5, 1_010_000.0),
    (4.0, 1_240_000.0),
];

/// The next report, in the states that wait for it.
const NEXT: (f32, f32) = (4.5, 1_360_000.0);

const BASES: [&str; 3] = ["直近 1 時間", "直近 2 時間", "今夜の平均"];
const SPANS: [f32; 3] = [1.0, 2.0, 0.0];

const SCALE: Scale = Scale::new(0.0, 2.0, 0.5);

/// The pace over `span` hours (0: the whole night) at the last of `reports`.
fn pace(reports: &[(f32, f32)], span: f32) -> f32 {
    let (now, used) = reports[reports.len() - 1];
    let from = if span <= 0.0 { 0.0 } else { now - span };
    let past = reports
        .iter()
        .rev()
        .find(|(h, _)| *h <= from + 1e-3)
        .copied()
        .unwrap_or(reports[0]);
    (used - past.1) / (now - past.0).max(1e-3)
}

/// Where the forecast from the last of `reports` ends on `basis`.
fn end_of(reports: &[(f32, f32)], basis: usize) -> End {
    let (now, used) = reports[reports.len() - 1];
    let p = pace(reports, SPANS[basis]);
    match meets(BUDGET, used, now, p, NIGHT) {
        Some(hour) => End {
            hour,
            tokens: BUDGET,
            met: true,
        },
        None => End {
            hour: NIGHT,
            tokens: (used + p * (NIGHT - now)).min(BUDGET),
            met: false,
        },
    }
}

/// How long the night is, in hours from 22:00.
const NIGHT: f32 = 8.0;

/// The basis the sample to try shows for its value: the two hours first.
fn basis_of(value: u16) -> usize {
    match value {
        0 => 1,
        1 => 0,
        _ => 2,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 116) + scaled(th, 26))
}

fn forecast_line(end: End, basis: usize) -> ShellText {
    if end.met {
        format::text(format_args!(
            "{}の速さなら、{} ごろ上限に届く",
            BASES[basis],
            clock(end.hour).as_str()
        ))
    } else {
        format::text(format_args!("{}の速さなら、朝までは届かない", BASES[basis]))
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let mut basis = 1;
        let mut next = None;
        let mut arriving = None;
        let mut was_end = None;
        let mut all: Vec<(f32, f32)> = REPORTS.to_vec();
        let mut line;
        let mut warn = false;
        if look.trying {
            basis = basis_of(look.value);
            if let Some(t) = plot::value_since(look).filter(|_| look.was != look.value) {
                was_end = Some((end_of(&all, basis_of(look.was)), t));
            }
            line = forecast_line(end_of(&all, basis), basis);
        } else {
            line = forecast_line(end_of(&all, basis), basis);
            match look.state {
                ShellPartStateV1::Running => {
                    next = Some((NEXT.0, Reading::Pending));
                    line = format::plain("02:30 の報告を待っています");
                }
                ShellPartStateV1::Done => {
                    let before = end_of(&all, basis);
                    all.push(NEXT);
                    next = Some((NEXT.0, Reading::Value(NEXT.1)));
                    arriving = plot::since(look);
                    was_end = arriving.map(|t| (before, t));
                    line = format::text(format_args!(
                        "02:30 の報告が届いた。見込みは {} ごろ",
                        clock(end_of(&all, basis).hour).as_str()
                    ));
                }
                ShellPartStateV1::Failed => {
                    next = Some((NEXT.0, Reading::Failed));
                    line = format::plain("02:30 の報告が届かず、見込みを出せません");
                    warn = true;
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        body,
                        body.x,
                        body.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        "使った量（百万トークン）",
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: body.x,
                            y: body.y + scaled(&th, 18),
                            w: body.w,
                            h: body.h - scaled(&th, 20),
                        },
                        "値がありません",
                        "夜間の実行を始めていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        let reports: &[(f32, f32)] =
            if next.is_some_and(|(_, v): (f32, Reading)| v.value().is_some()) {
                &all[..all.len() - 1]
            } else {
                &all
            };
        draw_night(
            surface,
            body,
            reports,
            next,
            arriving,
            end_of(&all, basis),
            was_end,
            BUDGET,
            &SCALE,
            look,
        );
        let ny = body.bottom() - scaled(&th, 6);
        plot::example_tag(
            surface,
            ShellRect {
                y: ny - scaled(&th, 15) / 2,
                h: scaled(&th, 15),
                ..body
            },
            look.ground,
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: body.w - plot::example_w(&th) - scaled(&th, 8),
                ..body
            },
            body.x,
            ny,
            plot::note(&th, if warn { th.attention } else { th.ink_soft }),
            line.as_str(),
        );
        if look.trying {
            plot::chips(
                surface,
                &plot::chip_rects(&th, r, &BASES),
                &BASES,
                basis,
                look,
                0,
            );
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(BAR_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(BAR_MS.max(STROKE_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for rect in plot::chip_rects(th, r, &BASES) {
        out.push(rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    // Chip `control` is basis `control`; the value that shows it is the
    // other way round for the first two (`basis_of`).
    let to = match control {
        0 => 1,
        1 => 0,
        _ => 2,
    };
    (to != tried.value).then(|| tried.valued(to, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "token-forecast",
    group: ShellPartGroupV1::Charts,
    name: "トークンの見込み",
    role: "今の速さで続けたとき、1 晩の上限に届く時刻を見込む。使った量の線を、点線で上限まで延ばし、速さを測る幅を選べる",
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
    play_ms: plot::longest(BAR_MS, STROKE_MS) + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

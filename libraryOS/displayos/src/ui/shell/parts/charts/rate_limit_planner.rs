//! rate-limit-planner（夜間の実行の計画）: read for Kagiroi — when, and how
//! many times, to run the nightly work so that it stays within the night's
//! limit. The runs stand on a time line across the night, each as long as
//! a run takes; under them, what they are expected to use is stacked on a
//! scale of tokens against the limit. A run that would go past the limit
//! is striped in the color of attention and crossed. Asked for one run
//! more or less, the runs move to their new places on a spring and the
//! stack follows. While the night goes on, the runs done are filled, the
//! one at work has a turning ring, the ones to come are outlined.
//!
//! The sample is an example: a run of about 40 minutes and 250,000
//! tokens, against a limit of 2,000,000 a night set by the person.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading, Scale};

/// How a planned run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Run {
    /// Planned, not begun.
    Planned,
    /// Done.
    Done,
    /// At work.
    Working,
    /// Stopped: the limit was reached.
    Stopped,
}

/// A plan: how many runs, how long each takes (hours), what each uses,
/// and the limit.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Plan {
    pub runs: usize,
    pub hours: f32,
    pub each: u32,
    pub limit: u32,
}

/// When run `k` of `n` starts, in hours from the start of an `night`-hour
/// night: spread evenly.
pub(in super::super) fn start_of(k: usize, n: usize, night: f32) -> f32 {
    night * k as f32 / n.max(1) as f32
}

const NIGHT: f32 = 8.0;

fn line_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 40),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 40) - scaled(th, 6),
        h: scaled(th, 16),
    }
}

/// The plan in `r`: `plan`, the runs moving from `was` runs `since` ago;
/// `runs` how each stands.
pub(in super::super) fn draw_plan(
    surface: &mut Surface<'_>,
    r: ShellRect,
    plan: &Plan,
    was: Option<(usize, u64)>,
    runs: &[Run],
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let t = was.map_or(1.0, |(_, s)| plot::bar_t(Some(s)));
    let line = line_rect(&th, r);
    let _ = plot::words(
        surface,
        r,
        r.x,
        line.y + line.h / 2,
        plot::note(&th, th.ink_soft),
        "実行",
    );
    let x_of = |h: f32| line.x as f32 + (line.w - 1) as f32 * (h / NIGHT);
    for (h, name) in [
        (0.0, "22 時"),
        (2.0, "0 時"),
        (4.0, "2 時"),
        (6.0, "4 時"),
        (8.0, "6 時"),
    ] {
        let x = libm::roundf(x_of(h)) as i32;
        plot::vrule(
            surface,
            x,
            line.y,
            line.bottom(),
            th.line,
            plot::grid_alpha(&th),
        );
        let w = paint::measure(name, plot::note(&th, [0; 3]));
        let _ = plot::words(
            surface,
            r,
            (x - w / 2).clamp(r.x, r.right() - w),
            line.bottom() + scaled(&th, 8),
            plot::note(&th, th.ink_faint),
            name,
        );
    }
    // The runs on the night, moving from where the old plan put them.
    let within = (plan.limit / plan.each.max(1)) as usize;
    for k in 0..plan.runs {
        let to = start_of(k, plan.runs, NIGHT);
        let from = was.map_or(
            to,
            |(n, _)| if k < n { start_of(k, n, NIGHT) } else { NIGHT },
        );
        let h = plot::lerp(from, to, t);
        let x0 = libm::roundf(x_of(h)) as i32;
        let x1 = libm::roundf(x_of((h + plan.hours).min(NIGHT))) as i32;
        let piece = ShellRect {
            x: x0 + 1,
            y: line.y + scaled(&th, 2),
            w: (x1 - x0 - 2).max(3),
            h: line.h - scaled(&th, 4),
        };
        let over = k >= within;
        let state = runs.get(k).copied().unwrap_or(Run::Planned);
        let (kind, color) = match (state, over) {
            (Run::Done, _) => (Fill::Solid, th.brand_low),
            (Run::Working, _) => (Fill::Solid, th.brand_low),
            (Run::Stopped, _) => (Fill::Stripes, th.attention),
            (Run::Planned, true) => (Fill::Stripes, th.attention),
            (Run::Planned, false) => (Fill::Outline, th.brand_low),
        };
        plot::fill(surface, piece, kind, color, 1.0);
        let label = format::text(format_args!("{}", k + 1));
        let ink = if kind == Fill::Solid {
            ground
        } else {
            th.ink_soft
        };
        let _ = plot::words_mid(
            surface,
            piece,
            piece.x + piece.w / 2,
            piece.y + piece.h / 2,
            plot::digits(&th, 11, ink),
            label.as_str(),
        );
        if state == Run::Working {
            let size = scaled(&th, 10) as f32;
            plot::missing(
                surface,
                Reading::Pending,
                (piece.right() + scaled(&th, 7)) as f32,
                (piece.y + piece.h / 2) as f32,
                size,
                look,
                1.0,
            );
        }
        if over || state == Run::Stopped {
            let size = scaled(&th, 8) as f32;
            kit::mark(
                surface,
                (piece.x + piece.w / 2) as f32 - size / 2.0,
                (line.y - scaled(&th, 1)) as f32 - size,
                size,
                kit::Mark::Cross,
                1.0,
                th.attention,
            );
        }
    }
    // What the plan will use, stacked against the limit.
    let bar = ShellRect {
        x: line.x,
        y: line.bottom() + scaled(&th, 26),
        w: line.w,
        h: scaled(&th, 10),
    };
    let _ = plot::words(
        surface,
        r,
        r.x,
        bar.y + bar.h / 2,
        plot::note(&th, th.ink_soft),
        "使う量",
    );
    let scale = Scale::new(0.0, 3.0, 1.0);
    let bx = |tokens: f32| scale.at(tokens / 1e6, bar.x as f32, (bar.right() - 1) as f32);
    paint::fill_round_rect(surface, bar, scaled(&th, 3), th.line, plot::grid_alpha(&th));
    let shown = plot::lerp(
        was.map_or(plan.runs, |(n, _)| n) as f32,
        plan.runs as f32,
        t,
    )
    .max(0.0);
    let whole = libm::floorf(shown) as usize;
    for k in 0..=whole {
        let part = if k < whole { 1.0 } else { shown - whole as f32 };
        if part <= 0.0 {
            continue;
        }
        let a = k as f32 * plan.each as f32;
        let b = a + part * plan.each as f32;
        let xa = libm::roundf(bx(a)) as i32;
        let xb = libm::roundf(bx(b).min(bar.right() as f32)) as i32;
        let over = b > plan.limit as f32 + 1.0;
        plot::fill(
            surface,
            ShellRect {
                x: xa,
                w: (xb - xa - 1).max(1),
                ..bar
            },
            if over { Fill::Stripes } else { Fill::Solid },
            if over { th.attention } else { th.brand_low },
            1.0,
        );
    }
    let limit_x = libm::roundf(bx(plan.limit as f32)) as i32;
    paint::blend_rect(
        surface,
        ShellRect {
            x: limit_x - 1,
            y: bar.y - scaled(&th, 4),
            w: 2,
            h: bar.h + scaled(&th, 8),
        },
        th.ink,
        230,
    );
    let _ = plot::words(
        surface,
        r,
        limit_x + scaled(&th, 4),
        bar.y - scaled(&th, 7),
        plot::note(&th, th.ink_soft),
        "上限",
    );
    plot::x_axis(
        surface,
        r,
        ShellRect {
            y: bar.bottom(),
            h: 0,
            ..bar
        },
        &scale,
        bar.bottom() + scaled(&th, 9),
        "百万",
        false,
    );
}

// ---- the sample -------------------------------------------------------------------

const PLAN: Plan = Plan {
    runs: 6,
    hours: 40.0 / 60.0,
    each: 250_000,
    limit: 2_000_000,
};

const MOST: usize = 12;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 112))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 112) + scaled(th, 30))
}

/// The two steppers of the sample: one run less, one more.
fn step_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let s = scaled(th, 24);
    let y = r.bottom() - s;
    [
        ShellRect {
            x: r.x,
            y,
            w: s,
            h: s,
        },
        ShellRect {
            x: r.x + s + scaled(th, 6),
            y,
            w: s,
            h: s,
        },
    ]
}

fn note(plan: &Plan) -> (ShellText, bool) {
    let total = plan.runs as u32 * plan.each;
    if total > plan.limit {
        let within = plan.limit / plan.each;
        (
            format::text(format_args!(
                "{} 回目からは上限を超えます。{} 回までにしてください",
                within + 1,
                within
            )),
            true,
        )
    } else {
        (
            format::text(format_args!(
                "{} 回で {} トークン（上限の {}%）",
                plan.runs,
                plot::count(u64::from(total)).as_str(),
                total * 100 / plan.limit
            )),
            false,
        )
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let mut plan = PLAN;
        let mut was = None;
        let mut runs = [Run::Planned; MOST];
        let (mut line, mut warn) = note(&plan);
        let mut mark = None;
        if look.trying {
            plan.runs = usize::from(look.value).clamp(1, MOST);
            if look.value == 0 {
                plan.runs = PLAN.runs;
            }
            if let Some(t) = plot::value_since(look) {
                let w = if look.was == 0 {
                    PLAN.runs
                } else {
                    usize::from(look.was)
                };
                if w != plan.runs {
                    was = Some((w, t));
                }
            }
            (line, warn) = note(&plan);
        } else {
            match look.state {
                ShellPartStateV1::Running => {
                    runs[..3].fill(Run::Done);
                    runs[3] = Run::Working;
                    line = format::plain("4 回目を動かしています");
                    warn = false;
                }
                ShellPartStateV1::Done => {
                    runs[..6].fill(Run::Done);
                    line = format::text(format_args!(
                        "6 回とも終えた。使ったのは {} トークン",
                        plot::count(1_480_000).as_str()
                    ));
                    mark = Some(kit::Mark::Check);
                }
                ShellPartStateV1::Failed => {
                    runs[..5].fill(Run::Done);
                    runs[5] = Run::Stopped;
                    line = format::plain("5 回で上限に届いたので、6 回目を止めた");
                    warn = true;
                    mark = Some(kit::Mark::Cross);
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        body,
                        body.x,
                        body.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        "夜間の実行の計画",
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: body.x,
                            y: body.y + scaled(&th, 18),
                            w: body.w,
                            h: body.h - scaled(&th, 20),
                        },
                        "計画がありません",
                        "夜間の実行は切ってあります",
                    );
                    return;
                }
                _ => {}
            }
        }
        let cy = body.y + scaled(&th, 7);
        let count = format::text(format_args!("{} 回", plan.runs));
        let tag_w = plot::example_w(&th);
        plot::example_tag(
            surface,
            ShellRect {
                h: scaled(&th, 15),
                ..body
            },
            look.ground,
        );
        let cw = plot::words_right(
            surface,
            body,
            body.right() - tag_w - scaled(&th, 8),
            cy,
            plot::digits(&th, 12, th.ink),
            count.as_str(),
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: body.w - tag_w - cw - scaled(&th, 16),
                ..body
            },
            body.x,
            cy,
            th.text(12, th.ink_soft),
            "夜間の実行の計画（1 回 40 分、25 万トークン）",
        );
        draw_plan(surface, body, &plan, was, &runs[..plan.runs], look);
        let ny = body.bottom() - scaled(&th, 6);
        let mut x = body.x;
        if let Some(m) = mark {
            let size = scaled(&th, 10) as f32;
            let c = if m == kit::Mark::Check {
                th.ok
            } else {
                th.attention
            };
            kit::mark(
                surface,
                x as f32,
                ny as f32 - size / 2.0,
                size,
                m,
                kit::mark_drawn(look),
                c,
            );
            x += size as i32 + scaled(&th, 5);
        }
        let _ = plot::words(
            surface,
            body,
            x,
            ny,
            plot::note(&th, if warn { th.attention } else { th.ink_faint }),
            line.as_str(),
        );
        if look.trying {
            for (k, (rect, sign)) in step_rects(&th, r).iter().zip(["−", "＋"]).enumerate() {
                let touch = look.touch_of(k as u8);
                widgets::button(
                    surface,
                    *rect,
                    sign,
                    widgets::ButtonLevel::Normal,
                    widgets::touch_amount(touch, None, false),
                    touch == Touch::Pressed,
                );
            }
            let s = format::plain("回数を変える");
            let rect = step_rects(&th, r)[1];
            let _ = plot::words(
                surface,
                r,
                rect.right() + scaled(&th, 8),
                rect.y + rect.h / 2,
                plot::note(&th, th.ink_faint),
                s.as_str(),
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
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for rect in step_rects(th, r) {
        out.push(rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let now = if tried.value == 0 {
        PLAN.runs
    } else {
        usize::from(tried.value)
    };
    let next = if control == 0 {
        now.saturating_sub(1).max(1)
    } else {
        (now + 1).min(MOST)
    };
    (next != now).then(|| tried.valued(next as u16, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "rate-limit-planner",
    group: ShellPartGroupV1::Charts,
    name: "夜間の実行の計画",
    role: "夜間の自動実行をいつ何回動かすかを、1 晩の上限に合わせて計画する。回数を変えると実行の位置と使う量が動き、上限を超える回に印が付く",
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
    play_ms: BAR_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

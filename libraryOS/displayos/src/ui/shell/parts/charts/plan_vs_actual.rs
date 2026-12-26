//! plan-vs-actual（目標と実測）: what was aimed at and what was measured,
//! a measure a row on one scale with its unit. The goal is an upright rule
//! across the row; the measured value a bar, the color of what is in order
//! up to the goal, and past it striped in the color of attention, with a
//! mark that says the same. A measure not taken yet has its goal and no
//! bar; one being taken a turning ring; one that failed a cross. A value
//! that comes grows its bar to its length on a spring.
//!
//! The sample's values are measured (pkg-chromium and live-swap,
//! 2026-12-08); of the goals only the first (2.75 s) is the user's, the
//! others are examples, and the part says so.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// One measure: its name, its goal (and whether the goal is an example),
/// and what was measured.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Goal<'a> {
    pub name: &'a str,
    pub goal: f32,
    pub example: bool,
    pub actual: Reading,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 124),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 124) - scaled(th, 84),
        h: row_h(th) * rows as i32,
    }
}

/// The rows in `r` on `scale`; row `arriving` growing `since` ago, row
/// `chosen` lit.
pub(in super::super) fn draw_goals(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    unit: &str,
    rows: &[Goal<'_>],
    scale: &Scale,
    arriving: Option<(usize, u64)>,
    chosen: Option<(usize, f32)>,
    line: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let keys = [
        (Key::Area(Fill::Solid), "実測", th.ok),
        (Key::Tick, "目標", th.ink),
    ];
    let mut x = r.right();
    for (key, name, color) in keys.iter().rev() {
        x -= plot::entry_w(&th, *key, name);
        let _ = plot::entry(surface, r, x, cy, *key, *color, name, ground, 1.0);
        x -= scaled(&th, 12);
    }
    let _ = plot::words(
        surface,
        ShellRect { w: x - r.x, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    let plot_r = plot_rect(&th, r, rows.len());
    for k in 0..scale.ticks() {
        let xk = libm::roundf(scale.at(scale.tick(k), plot_r.x as f32, (plot_r.right() - 1) as f32))
            as i32;
        plot::vrule(
            surface,
            xk,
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
        unit,
        false,
    );
    let x_of = |v: f32| {
        scale.at(
            v.clamp(scale.lo, scale.hi),
            plot_r.x as f32,
            (plot_r.right() - 1) as f32,
        )
    };
    let rh = row_h(&th);
    for (k, row) in rows.iter().enumerate() {
        let cy = plot_r.y + rh * k as i32 + rh / 2;
        let band = ShellRect {
            x: r.x,
            y: cy - rh / 2,
            w: r.w,
            h: rh,
        };
        let lit = chosen.filter(|(c, _)| *c == k).map_or(0.0, |(_, l)| l);
        if lit > 0.0 {
            paint::fill_round_rect(surface, band, scaled(&th, 3), th.line, (22.0 * lit) as u8);
        }
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 6),
                ..band
            },
            r.x,
            cy,
            plot::note(&th, th.ink),
            row.name,
        );
        let bar = ShellRect {
            x: plot_r.x,
            y: cy - scaled(&th, 4),
            w: 0,
            h: scaled(&th, 8),
        };
        let goal_x = libm::roundf(x_of(row.goal)) as i32;
        let since = arriving.filter(|(a, _)| *a == k).map(|(_, t)| t);
        let value_x = plot_r.right() + scaled(&th, 8);
        match row.actual {
            Reading::Value(v) => {
                let shown = plot::lerp(0.0, v, plot::bar_t(since)).max(0.0);
                let end = libm::roundf(x_of(shown)) as i32;
                let within = end.min(goal_x);
                if within > bar.x {
                    plot::fill(
                        surface,
                        ShellRect {
                            w: within - bar.x,
                            ..bar
                        },
                        Fill::Solid,
                        th.ok,
                        1.0,
                    );
                }
                if end > goal_x {
                    plot::fill(
                        surface,
                        ShellRect {
                            x: goal_x,
                            w: end - goal_x,
                            ..bar
                        },
                        Fill::Stripes,
                        th.attention,
                        1.0,
                    );
                }
                if lit > 0.0 {
                    paint::stroke_round_rect(
                        surface,
                        kit::grown(
                            ShellRect {
                                w: (end - bar.x).max(2),
                                ..bar
                            },
                            2,
                        ),
                        scaled(&th, 3),
                        look.live,
                        (230.0 * lit) as u8,
                    );
                }
                let met = v <= row.goal;
                let size = scaled(&th, 9) as f32;
                let drawn = if since.is_some() {
                    kit::mark_drawn(look)
                } else {
                    1.0
                };
                kit::mark(
                    surface,
                    value_x as f32,
                    cy as f32 - size / 2.0,
                    size,
                    if met {
                        kit::Mark::Check
                    } else {
                        kit::Mark::Cross
                    },
                    drawn,
                    if met { th.ok } else { th.attention },
                );
                let s = format::text(format_args!(
                    "{} / {}",
                    plot::number(f64::from(v), 2).as_str(),
                    plot::number(f64::from(row.goal), 2).as_str()
                ));
                let _ = plot::words(
                    surface,
                    band,
                    value_x + size as i32 + scaled(&th, 4),
                    cy,
                    plot::digits(&th, 11, if met { th.ink_soft } else { th.attention }),
                    s.as_str(),
                );
            }
            other => {
                let size = scaled(&th, 10) as f32;
                plot::missing(
                    surface,
                    other,
                    bar.x as f32 + size / 2.0 + 2.0,
                    cy as f32,
                    size,
                    look,
                    kit::mark_drawn(look),
                );
                let s = format::text(format_args!(
                    "— / {}",
                    plot::number(f64::from(row.goal), 2).as_str()
                ));
                let _ = plot::words(
                    surface,
                    band,
                    value_x + scaled(&th, 13),
                    cy,
                    plot::digits(&th, 11, th.ink_faint),
                    s.as_str(),
                );
            }
        }
        // The goal across the row: a dashed rule when it is an example.
        if row.example {
            plot::vdash(
                surface,
                goal_x,
                cy - scaled(&th, 7),
                cy + scaled(&th, 7),
                th.ink,
                230,
                2,
                2,
            );
        } else {
            paint::blend_rect(
                surface,
                ShellRect {
                    x: goal_x - 1,
                    y: cy - scaled(&th, 7),
                    w: 2,
                    h: scaled(&th, 14),
                },
                th.ink,
                240,
            );
        }
    }
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.bottom() - scaled(&th, 6),
        plot::note(&th, th.ink_faint),
        line,
    );
}

// ---- the sample -------------------------------------------------------------------

/// Measured values (pkg-chromium: the candidate's medians; live-swap: the
/// fifth run); the goals of the last three are examples.
const ROWS: [Goal<'static>; 4] = [
    Goal {
        name: "codex login → フォーム",
        goal: 2.75,
        example: false,
        actual: Reading::Value(2.52),
    },
    Goal {
        name: "入れ替えで止まった間",
        goal: 1.0,
        example: true,
        actual: Reading::Value(0.968),
    },
    Goal {
        name: "正常の確認まで",
        goal: 2.0,
        example: true,
        actual: Reading::Value(1.479),
    },
    Goal {
        name: "起動からプロンプト",
        goal: 4.0,
        example: true,
        actual: Reading::Value(4.32),
    },
];

const SCALE: Scale = Scale::new(0.0, 5.0, 1.0);
const TITLE: &str = "目標と実測";
const NOTE: &str = "点線の目標は例。実線は決まった目標";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 20) + row_h(th) * 4 + scaled(th, 32),
    )
}

fn readout(row: &Goal<'_>) -> ShellText {
    match row.actual {
        Reading::Value(v) if v <= row.goal => format::text(format_args!(
            "{}　目標より {} 秒速い",
            row.name,
            plot::number(f64::from(row.goal - v), 2).as_str()
        )),
        Reading::Value(v) => format::text(format_args!(
            "{}　目標より {} 秒遅い",
            row.name,
            plot::number(f64::from(v - row.goal), 2).as_str()
        )),
        other => format::text(format_args!("{}　{}", row.name, plot::missing_words(other))),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let mut rows = ROWS;
        let mut chosen = None;
        let mut arriving = None;
        let mut line = format::plain(NOTE);
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                line = readout(&rows[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((3, look.out(0, TOUCH_MS)));
                    line = readout(&rows[3]);
                }
                ShellPartStateV1::Running => {
                    rows[0].actual = Reading::Pending;
                    line = format::plain("codex login からフォームまでを測っています");
                }
                ShellPartStateV1::Done => {
                    arriving = plot::since(look).map(|t| (0, t));
                    line = format::plain("codex login からフォームまで: 目標に届いた");
                }
                ShellPartStateV1::Failed => {
                    rows[0].actual = Reading::Failed;
                    line = format::plain("フォームに届かず、測れませんでした");
                }
                ShellPartStateV1::Disabled => {
                    for row in &mut rows {
                        row.actual = Reading::Absent;
                    }
                    line = format::plain("目標だけがあり、まだ測っていません");
                }
                _ => {}
            }
        }
        draw_goals(
            surface,
            r,
            TITLE,
            "秒",
            &rows,
            &SCALE,
            arriving,
            chosen,
            line.as_str(),
            look,
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(TOUCH_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(BAR_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let plot_r = plot_rect(th, r, ROWS.len());
    for k in 0..ROWS.len() as i32 {
        out.push(ShellRect {
            x: r.x,
            y: plot_r.y + row_h(th) * k,
            w: r.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let k = u16::from(control) + 1;
    Some(tried.valued(if tried.value == k { 0 } else { k }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "plan-vs-actual",
    group: ShellPartGroupV1::Charts,
    name: "目標と実測",
    role: "目標と実測を項目ごとに並べる。目標は縦の線、実測は棒で、目標を超えた分は斜線と注意の色、印でも示す（ログインの時間の目標 2.75 秒など）",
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
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

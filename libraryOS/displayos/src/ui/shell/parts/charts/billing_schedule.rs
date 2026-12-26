//! billing-schedule（上限の区切りの予定）: read for Kagiroi — there is no
//! bill in Kagiroi; what comes round on a schedule are the limits of use:
//! a night's, a day's and a week's. Each is a row: how much of it is used
//! (a bar) and how far its period has gone (a thin line under it), on one
//! scale of shares, and when it comes round again. When a period comes
//! round its bar goes back to nothing on a spring; a limit not set has no
//! bar and says so.
//!
//! The sample is an example, seen at 02:00 on a Tuesday night.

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

/// One limit: its name, its period, how much of it is used and how far
/// the period has gone (shares, 0.0 to 1.0), and when it comes round.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Period<'a> {
    pub name: &'a str,
    pub span: &'a str,
    pub used: Reading,
    pub gone: f32,
    pub round: &'a str,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 21)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 112),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 112) - scaled(th, 96),
        h: row_h(th) * rows as i32,
    }
}

/// The periods in `r`; row `coming_round` going back to nothing `since`
/// ago; row `chosen` lit.
pub(in super::super) fn draw_periods(
    surface: &mut Surface<'_>,
    r: ShellRect,
    periods: &[Period<'_>],
    coming_round: Option<(usize, u64)>,
    chosen: Option<(usize, f32)>,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let keys = [
        (Key::Area(Fill::Solid), "使った", th.brand_low),
        (Key::Stroke(plot::Dash::Solid), "時間の進み", th.ink_soft),
    ];
    let mut x = r.right() - plot::example_w(&th) - scaled(&th, 10);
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
        "上限の区切り",
    );
    plot::example_tag(
        surface,
        ShellRect {
            h: scaled(&th, 15),
            ..r
        },
        ground,
    );
    let plot_r = plot_rect(&th, r, periods.len());
    let scale = Scale::new(0.0, 100.0, 25.0);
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
        &scale,
        plot_r.bottom() + scaled(&th, 8),
        "%",
        false,
    );
    let rh = row_h(&th);
    let x_of = |share: f32| scale.at(share * 100.0, plot_r.x as f32, (plot_r.right() - 1) as f32);
    for (k, p) in periods.iter().enumerate() {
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
        let name_w = plot::words(
            surface,
            band,
            r.x,
            cy - scaled(&th, 1),
            th.text(12, th.ink),
            p.name,
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 6),
                ..band
            },
            r.x + name_w + scaled(&th, 6),
            cy - scaled(&th, 1),
            plot::digits(&th, 11, th.ink_faint),
            p.span,
        );
        let t = coming_round
            .filter(|(c, _)| *c == k)
            .map(|(_, s)| plot::bar_t(Some(s)));
        let bar = ShellRect {
            x: plot_r.x,
            y: cy - scaled(&th, 5),
            w: 0,
            h: scaled(&th, 7),
        };
        match p.used {
            Reading::Value(used) => {
                let shown = t.map_or(used, |t| plot::lerp(used, 0.0, t)).max(0.0);
                let gone = t.map_or(p.gone, |t| plot::lerp(p.gone, 0.0, t)).max(0.0);
                let end = libm::roundf(x_of(shown)) as i32;
                if end > bar.x {
                    plot::fill(
                        surface,
                        ShellRect {
                            w: end - bar.x,
                            ..bar
                        },
                        Fill::Solid,
                        th.brand_low,
                        1.0,
                    );
                }
                let gx = libm::roundf(x_of(gone)) as i32;
                paint::blend_rect(
                    surface,
                    ShellRect {
                        x: plot_r.x,
                        y: bar.bottom() + scaled(&th, 3),
                        w: (gx - plot_r.x).max(1),
                        h: 2,
                    },
                    th.ink_soft,
                    230,
                );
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
                let pct = format::text(format_args!("{}%", libm::roundf(shown * 100.0) as u32));
                let _ = plot::words(
                    surface,
                    band,
                    plot_r.right() + scaled(&th, 8),
                    cy - scaled(&th, 1),
                    plot::digits(&th, 11, th.ink),
                    pct.as_str(),
                );
            }
            other => {
                let size = scaled(&th, 10) as f32;
                plot::missing(
                    surface,
                    other,
                    plot_r.x as f32 + size / 2.0 + 2.0,
                    cy as f32,
                    size,
                    look,
                    kit::mark_drawn(look),
                );
                let words = if other == Reading::Absent {
                    "上限なし"
                } else {
                    plot::missing_words(other)
                };
                let _ = plot::words(
                    surface,
                    band,
                    plot_r.x + size as i32 + scaled(&th, 8),
                    cy,
                    plot::note(&th, th.ink_faint),
                    words,
                );
            }
        }
        let _ = plot::words_right(
            surface,
            band,
            r.right(),
            cy - scaled(&th, 1),
            plot::note(&th, th.ink_soft),
            p.round,
        );
    }
}

// ---- the sample -------------------------------------------------------------------

/// An example, at 02:00 on a Tuesday night.
const PERIODS: [Period<'static>; 3] = [
    Period {
        name: "1 晩",
        span: "22:00–06:00",
        used: Reading::Value(0.62),
        gone: 0.5,
        round: "06:00 に戻る",
    },
    Period {
        name: "1 日",
        span: "00:00–24:00",
        used: Reading::Value(0.41),
        gone: 2.0 / 24.0,
        round: "24:00 に戻る",
    },
    Period {
        name: "週",
        span: "月–日",
        used: Reading::Value(0.23),
        gone: 26.0 / 168.0,
        round: "月曜 00:00 に戻る",
    },
];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 20) + row_h(th) * 3 + scaled(th, 32),
    )
}

fn readout(p: &Period<'_>) -> ShellText {
    match p.used {
        Reading::Value(u) => format::text(format_args!(
            "{}　使った {}%、時間は {}% 過ぎた。{}",
            p.name,
            libm::roundf(u * 100.0) as u32,
            libm::roundf(p.gone * 100.0) as u32,
            p.round
        )),
        other => format::text(format_args!("{}　{}", p.name, plot::missing_words(other))),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut periods = PERIODS;
        let mut chosen = None;
        let mut coming_round = None;
        let mut line = format::plain("火曜 02:00 の時点");
        let mut mark = None;
        let mut warn = false;
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                line = readout(&periods[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((0, look.out(0, TOUCH_MS)));
                    line = readout(&periods[0]);
                }
                ShellPartStateV1::Done => {
                    match plot::since(look) {
                        Some(t) => coming_round = Some((0, t)),
                        None => {
                            periods[0].used = Reading::Value(0.0);
                            periods[0].gone = 0.0;
                        }
                    }
                    periods[0].round = "次は明日の 06:00";
                    line = format::plain("06:00 になり、1 晩の上限が戻りました");
                    mark = Some(kit::Mark::Check);
                }
                ShellPartStateV1::Failed => {
                    periods[1].used = Reading::Failed;
                    line = format::plain("1 日の使った量を読めませんでした");
                    warn = true;
                }
                ShellPartStateV1::Disabled => {
                    for p in &mut periods {
                        p.used = Reading::Absent;
                        p.round = "";
                    }
                    line = format::plain("上限をまだ決めていません");
                }
                _ => {}
            }
        }
        draw_periods(surface, r, &periods, coming_round, chosen, look);
        let ny = r.bottom() - scaled(&th, 6);
        let mut x = r.x;
        if let Some(m) = mark {
            let size = scaled(&th, 10) as f32;
            kit::mark(
                surface,
                x as f32,
                ny as f32 - size / 2.0,
                size,
                m,
                kit::mark_drawn(look),
                th.ok,
            );
            x += size as i32 + scaled(&th, 5);
        }
        let _ = plot::words(
            surface,
            r,
            x,
            ny,
            plot::note(&th, if warn { th.attention } else { th.ink_faint }),
            line.as_str(),
        );
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(TOUCH_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(BAR_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let plot_r = plot_rect(th, r, PERIODS.len());
    for k in 0..PERIODS.len() as i32 {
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
    id: "billing-schedule",
    group: ShellPartGroupV1::Charts,
    name: "上限の区切りの予定",
    role: "利用量の上限の区切り（1 晩、1 日、週）ごとに、使った割合と時間の進み、いつ戻るかを並べる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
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

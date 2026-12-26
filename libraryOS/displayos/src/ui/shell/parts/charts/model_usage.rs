//! model-usage（モデルの使用）: which models an agent called, how often and
//! with how many tokens, a model a row with its bar on one scale. Switched
//! between the count of calls and the tokens, the bars take their new
//! lengths on a spring and the scale changes with them. A call going on
//! is a turning ring after its model's bar; when it ends the bar grows by
//! it and the count rolls.
//!
//! The values are given by Claude Code; the part draws them. The sample
//! is an example of a night's calls.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading, Scale};

/// One model and what it was used for.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Model<'a> {
    pub name: &'a str,
    pub calls: Reading,
    pub tokens: Reading,
    /// A call to it is going on.
    pub calling: bool,
}

/// What the bars show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Count {
    Calls,
    Tokens,
}

fn scale_of(count: Count) -> (Scale, &'static str, f32) {
    match count {
        Count::Calls => (Scale::new(0.0, 250.0, 50.0), "回", 1.0),
        Count::Tokens => (Scale::new(0.0, 1.0, 0.25), "百万", 1e6),
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 62),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 62) - scaled(th, 62),
        h: row_h(th) * rows as i32,
    }
}

/// The models in `r`, showing `count`, changed from `was` `since` ago; one
/// model's value grown from `grown` (row, old value) `since` ago.
pub(in super::super) fn draw_models(
    surface: &mut Surface<'_>,
    r: ShellRect,
    models: &[Model<'_>],
    count: Count,
    was: Option<(Count, u64)>,
    grown: Option<(usize, f32, u64)>,
    chosen: Option<(usize, f32)>,
    look: &PartLook,
) {
    let th = surface.th;
    let plot_r = plot_rect(&th, r, models.len());
    let t = was.map_or(1.0, |(_, s)| plot::bar_t(Some(s)));
    let (to, unit, per) = scale_of(count);
    let (from, _, from_per) = was.map_or(scale_of(count), |(c, _)| scale_of(c));
    // The scale moves with the bars: from where the old one ended, the new
    // one's ticks at the new one's places.
    let hi = plot::lerp(from.hi, to.hi, t.clamp(0.0, 1.0));
    let scale = Scale::new(0.0, hi, to.step);
    for k in 0..scale.ticks() {
        let x = libm::roundf(scale.at(scale.tick(k), plot_r.x as f32, (plot_r.right() - 1) as f32))
            as i32;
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
        &scale,
        plot_r.bottom() + scaled(&th, 8),
        unit,
        false,
    );
    let rh = row_h(&th);
    let value = |m: &Model<'_>, c: Count| match c {
        Count::Calls => m.calls,
        Count::Tokens => m.tokens,
    };
    for (k, m) in models.iter().enumerate() {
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
        let _ = plot::words(surface, band, r.x, cy, th.text(12, th.ink), m.name);
        let x_of = |v: f32| {
            scale.at(
                v.clamp(0.0, scale.hi.max(1e-3)),
                plot_r.x as f32,
                (plot_r.right() - 1) as f32,
            )
        };
        match value(m, count) {
            Reading::Value(v) => {
                let now = v / per;
                let before = match (was, grown) {
                    (Some((c, _)), _) => value(m, c).value().map_or(0.0, |b| b / from_per),
                    (None, Some((row, old, _))) if row == k => old / per,
                    _ => now,
                };
                let bt = match (was, grown) {
                    (Some(_), _) => t,
                    (None, Some((row, _, s))) if row == k => plot::bar_t(Some(s)),
                    _ => 1.0,
                };
                let shown = plot::lerp(before, now, bt).max(0.0);
                let end = libm::roundf(x_of(shown)) as i32;
                let piece = ShellRect {
                    x: plot_r.x,
                    y: cy - scaled(&th, 4),
                    w: (end - plot_r.x).max(2),
                    h: scaled(&th, 8),
                };
                plot::fill(surface, piece, Fill::Solid, th.brand_low, 1.0);
                if lit > 0.0 {
                    paint::stroke_round_rect(
                        surface,
                        kit::grown(piece, 2),
                        scaled(&th, 3),
                        look.live,
                        (230.0 * lit) as u8,
                    );
                }
                if m.calling {
                    let size = scaled(&th, 10) as f32;
                    plot::missing(
                        surface,
                        Reading::Pending,
                        end as f32 + size / 2.0 + 4.0,
                        cy as f32,
                        size,
                        look,
                        1.0,
                    );
                }
                let text = match count {
                    Count::Calls => plot::count(v as u64),
                    Count::Tokens => plot::count(v as u64),
                };
                let old_text = match (grown, count) {
                    (Some((row, old, _)), Count::Calls) if row == k => plot::count(old as u64),
                    _ => text,
                };
                let style = plot::digits(&th, 11, th.ink_soft);
                let since = grown.filter(|(row, _, _)| *row == k).map(|(_, _, s)| s);
                kit::ticker(
                    surface,
                    r.right(),
                    plot::top(&th, cy, 11),
                    style,
                    old_text.as_str(),
                    text.as_str(),
                    text.as_str().len().max(old_text.as_str().len()),
                    since,
                    TICKER_MS,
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
                let _ = plot::words_right(
                    surface,
                    band,
                    r.right(),
                    cy,
                    plot::note(&th, th.ink_faint),
                    plot::missing_words(other),
                );
            }
        }
    }
}

// ---- the sample -------------------------------------------------------------------

/// A night's calls (an example).
const MODELS: [Model<'static>; 3] = [
    Model {
        name: "Opus",
        calls: Reading::Value(38.0),
        tokens: Reading::Value(912_000.0),
        calling: false,
    },
    Model {
        name: "Sonnet",
        calls: Reading::Value(126.0),
        tokens: Reading::Value(286_000.0),
        calling: false,
    },
    Model {
        name: "Haiku",
        calls: Reading::Value(214.0),
        tokens: Reading::Value(42_000.0),
        calling: false,
    },
];

const CHIPS: [&str; 2] = ["回数", "トークン"];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 340),
        scaled(th, 20) + row_h(th) * 3 + scaled(th, 32),
    )
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 26))
}

fn count_of(v: u16) -> Count {
    if v & 1 == 0 {
        Count::Calls
    } else {
        Count::Tokens
    }
}

fn readout(m: &Model<'_>) -> ShellText {
    match (m.calls, m.tokens) {
        (Reading::Value(c), Reading::Value(t)) => format::text(format_args!(
            "{}　{} 回、{} トークン（1 回あたり {}）",
            m.name,
            c as u32,
            plot::count(t as u64).as_str(),
            plot::count((t / c.max(1.0)) as u64).as_str()
        )),
        _ => format::text(format_args!("{}　{}", m.name, plot::missing_words(m.calls))),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let mut models = MODELS;
        let mut count = Count::Calls;
        let mut was = None;
        let mut grown = None;
        let mut chosen = None;
        let mut line = format::plain("今夜呼んだモデル");
        let mut warn = false;
        if look.trying {
            count = count_of(look.value);
            if let Some(t) = plot::value_since(look).filter(|_| count_of(look.was) != count) {
                was = Some((count_of(look.was), t));
            }
            let k = usize::from(look.value >> 1 & 0b11);
            if k > 0 {
                let lit = if look.was >> 1 & 0b11 == look.value >> 1 & 0b11 {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                line = readout(&models[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((0, look.out(0, TOUCH_MS)));
                    line = readout(&models[0]);
                }
                ShellPartStateV1::Running => {
                    models[0].calls = Reading::Value(37.0);
                    models[0].calling = true;
                    line = format::plain("Opus を呼んでいます");
                }
                ShellPartStateV1::Done => {
                    grown = plot::since(look).map(|s| (0, 37.0, s));
                    line = format::plain("Opus の呼び出しが終わり、38 回になった");
                }
                ShellPartStateV1::Failed => {
                    models[2].calls = Reading::Failed;
                    models[2].tokens = Reading::Failed;
                    line = format::plain("Haiku の記録を読めませんでした");
                    warn = true;
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        body,
                        body.x,
                        body.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        "モデルごとの呼び出し",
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
                        "まだモデルを呼んでいません",
                    );
                    return;
                }
                _ => {}
            }
        }
        let title = match count {
            Count::Calls => "モデルごとの呼び出し（回数）",
            Count::Tokens => "モデルごとの呼び出し（トークン）",
        };
        let _ = plot::words(
            surface,
            ShellRect {
                w: body.w - plot::example_w(&th) - scaled(&th, 8),
                ..body
            },
            body.x,
            body.y + scaled(&th, 7),
            th.text(12, th.ink_soft),
            title,
        );
        plot::example_tag(
            surface,
            ShellRect {
                h: scaled(&th, 15),
                ..body
            },
            look.ground,
        );
        draw_models(surface, body, &models, count, was, grown, chosen, look);
        let _ = plot::words(
            surface,
            body,
            body.x,
            body.bottom() - scaled(&th, 6),
            plot::note(&th, if warn { th.attention } else { th.ink_faint }),
            line.as_str(),
        );
        if look.trying {
            plot::chips(
                surface,
                &plot::chip_rects(&th, r, &CHIPS),
                &CHIPS,
                usize::from(look.value & 1),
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
        ShellPartStateV1::Done => look.within(BAR_MS.max(TICKER_MS + 2 * 45)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for rect in plot::chip_rects(th, r, &CHIPS) {
        out.push(rect);
    }
    let body = ShellRect { h: size(th).1, ..r };
    let plot_r = plot_rect(th, body, MODELS.len());
    for k in 0..MODELS.len() as i32 {
        out.push(ShellRect {
            x: body.x,
            y: plot_r.y + row_h(th) * k,
            w: body.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let next = match control {
        0 | 1 => (v & !1) | u16::from(control),
        c => {
            let k = u16::from(c) - 1;
            let chosen = v >> 1 & 0b11;
            (v & 1) | if chosen == k { 0 } else { k << 1 }
        }
    };
    (next != v).then(|| tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "model-usage",
    group: ShellPartGroupV1::Charts,
    name: "モデルの使用",
    role: "エージェントが呼んだモデルごとの回数とトークンを横の棒で比べる。回数とトークンを切り替えると、棒と目盛りが動く",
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
    controls,
    press,
    ..PartV1::BASE
};

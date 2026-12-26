//! trace-waterfall（処理の段の図）: one piece of work cut into its steps,
//! each a bar on a time axis from where it started to where it ended,
//! measured from one moment (the boundary of a live swap). Measured spans
//! are filled, spans given as examples only outlined and said to be
//! examples. A span not ended yet is a turning ring, one that never came a
//! dash, one that failed a cross; a span that ends grows to its length on
//! a spring. Pointed at, a step is lit and its numbers written under it.
//!
//! The sample is the swap of 1.0.0 for 2.0.0 recorded by the supervisor
//! (live-swap, 2026-12-08): the 968 ms the service stood still and the
//! 1,479 ms until the new version was known well are measured; the three
//! steps before them are examples of the record's other timings.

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

/// One step: its name, where it starts and ends (ms from the moment the
/// axis is measured from), whether it was measured, and its end as read.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Span<'a> {
    pub name: &'a str,
    pub start: f32,
    pub end: Reading,
    pub measured: bool,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 15)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 104),
        y: r.y + scaled(th, 22),
        w: r.w - scaled(th, 104) - scaled(th, 56),
        h: row_h(th) * rows as i32,
    }
}

/// The spans in `r` on `scale`; span `growing` ending `since` ago, span
/// `chosen` lit; `zero` names the moment the axis starts from.
pub(in super::super) fn draw_spans(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    spans: &[Span<'_>],
    scale: &Scale,
    zero: &str,
    growing: Option<(usize, u64)>,
    chosen: Option<(usize, f32)>,
    line: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let color = th.brand_low;
    let cy = r.y + scaled(&th, 7);
    let keys = [
        (Key::Area(Fill::Solid), "実測"),
        (Key::Area(Fill::Outline), "例"),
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
        title,
    );
    let plot_r = plot_rect(&th, r, spans.len());
    let x_of = |v: f32| {
        scale.at(
            v.clamp(scale.lo, scale.hi),
            plot_r.x as f32,
            (plot_r.right() - 1) as f32,
        )
    };
    for k in 0..scale.ticks() {
        let xk = libm::roundf(x_of(scale.tick(k))) as i32;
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
        "ms",
        false,
    );
    // The moment the axis is measured from.
    let zx = libm::roundf(x_of(0.0)) as i32;
    paint::blend_rect(
        surface,
        ShellRect {
            x: zx,
            y: plot_r.y - scaled(&th, 4),
            w: 1,
            h: plot_r.h + scaled(&th, 4),
        },
        th.ink,
        200,
    );
    let _ = plot::words(
        surface,
        r,
        zx + scaled(&th, 3),
        plot_r.y - scaled(&th, 6),
        plot::note(&th, th.ink_faint),
        zero,
    );
    let rh = row_h(&th);
    for (k, span) in spans.iter().enumerate() {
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
            span.name,
        );
        let bar_y = cy - scaled(&th, 4);
        let bar_h = scaled(&th, 8);
        let value_x = plot_r.right() + scaled(&th, 8);
        match span.end {
            Reading::Value(end) => {
                let since = growing.filter(|(g, _)| *g == k).map(|(_, t)| t);
                let shown = plot::lerp(span.start, end, plot::bar_t(since));
                let xa = libm::roundf(x_of(span.start)) as i32;
                let xb = libm::roundf(x_of(shown.max(span.start))) as i32;
                let piece = ShellRect {
                    x: xa,
                    y: bar_y,
                    w: (xb - xa).max(2),
                    h: bar_h,
                };
                plot::fill(
                    surface,
                    piece,
                    if span.measured {
                        Fill::Solid
                    } else {
                        Fill::Outline
                    },
                    color,
                    1.0,
                );
                if lit > 0.0 {
                    paint::stroke_round_rect(
                        surface,
                        kit::grown(piece, 2),
                        scaled(&th, 3),
                        look.live,
                        (230.0 * lit) as u8,
                    );
                }
                let s = plot::number(f64::from(end - span.start), 0);
                let w = plot::words(
                    surface,
                    band,
                    value_x,
                    cy,
                    plot::digits(&th, 11, if span.measured { th.ink } else { th.ink_soft }),
                    s.as_str(),
                );
                if !span.measured {
                    let _ = plot::words(
                        surface,
                        band,
                        value_x + w + scaled(&th, 3),
                        cy,
                        plot::note(&th, th.ink_faint),
                        "例",
                    );
                }
            }
            other => {
                let size = scaled(&th, 10) as f32;
                let x = x_of(span.start) + size / 2.0 + 1.0;
                plot::missing(
                    surface,
                    other,
                    x,
                    cy as f32,
                    size,
                    look,
                    kit::mark_drawn(look),
                );
                let _ = plot::words(
                    surface,
                    band,
                    value_x,
                    cy,
                    plot::note(&th, th.ink_faint),
                    plot::missing_words(other),
                );
            }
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

/// The swap of 1.0.0 for 2.0.0 (live-swap, fifth run): ms from the
/// boundary. The last two are measured.
const SPANS: [Span<'static>; 5] = [
    Span {
        name: "求めから境目まで",
        start: -230.0,
        end: Reading::Value(0.0),
        measured: false,
    },
    Span {
        name: "古い子の回収",
        start: 0.0,
        end: Reading::Value(40.0),
        measured: false,
    },
    Span {
        name: "新しい子の起動",
        start: 0.0,
        end: Reading::Value(410.0),
        measured: false,
    },
    Span {
        name: "最初の確定まで",
        start: 0.0,
        end: Reading::Value(968.0),
        measured: true,
    },
    Span {
        name: "正常の確認まで",
        start: 0.0,
        end: Reading::Value(1_479.0),
        measured: true,
    },
];

const SCALE: Scale = Scale::new(-500.0, 1_500.0, 500.0);
const TITLE: &str = "入れ替えの段（1.0.0 → 2.0.0）";
const NOTE: &str = "止まっていたのは、境目から最初の確定までの 968 ms";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 22) + row_h(th) * SPANS.len() as i32 + scaled(th, 30),
    )
}

fn readout(span: &Span<'_>) -> ShellText {
    match span.end {
        Reading::Value(end) => format::text(format_args!(
            "{}　{} ms（{} から {}）",
            span.name,
            plot::number(f64::from(end - span.start), 0).as_str(),
            plot::number(f64::from(span.start), 0).as_str(),
            plot::number(f64::from(end), 0).as_str()
        )),
        other => format::text(format_args!(
            "{}　{}",
            span.name,
            plot::missing_words(other)
        )),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut spans = SPANS;
        let mut chosen = None;
        let mut growing = None;
        let mut title = TITLE;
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
                line = readout(&spans[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((3, look.out(0, TOUCH_MS)));
                    line = readout(&spans[3]);
                }
                ShellPartStateV1::Running => {
                    spans[3].end = Reading::Pending;
                    // Where it will start is not known before the first
                    // checkpoint either.
                    spans[4].start = 0.0;
                    spans[4].end = Reading::Pending;
                    line = format::plain("新しい版の最初の確定を待っています");
                }
                ShellPartStateV1::Done => {
                    growing = plot::since(look).map(|t| (4, t));
                    line = format::plain("正常を確かめました。入れ替えは終わりです");
                }
                ShellPartStateV1::Failed => {
                    title = "入れ替えの段（2.0.0 → 3.0.0）";
                    spans[3].end = Reading::Absent;
                    spans[4].start = 0.0;
                    spans[4].end = Reading::Failed;
                    line = format::plain("3.0.0 は 20 秒のうちに正常を知らせず、戻した");
                }
                ShellPartStateV1::Disabled => {
                    let _ = plot::words(
                        surface,
                        r,
                        r.x,
                        r.y + scaled(&th, 7),
                        th.text(12, th.ink_soft),
                        TITLE,
                    );
                    plot::nothing(
                        surface,
                        ShellRect {
                            x: r.x,
                            y: r.y + scaled(&th, 18),
                            w: r.w,
                            h: r.h - scaled(&th, 20),
                        },
                        "値がありません",
                        "まだ入れ替えていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_spans(
            surface,
            r,
            title,
            &spans,
            &SCALE,
            "境目",
            growing,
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
        ShellPartStateV1::Done => look.within(BAR_MS),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let plot_r = plot_rect(th, r, SPANS.len());
    for k in 0..SPANS.len() as i32 {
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
    id: "trace-waterfall",
    group: ShellPartGroupV1::Charts,
    name: "処理の段の図",
    role: "一つの作業を段に分け、ある時点からの時間を横の棒で並べる（入れ替えの記録: 境目、古い子の回収、新しい子の起動、最初の確定、正常の確認）",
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

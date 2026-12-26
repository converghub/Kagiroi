//! number-ticker（桁ごとに回る数字）: a measured value with its bar. When
//! the value changes, each digit rolls on its own strip to its new place,
//! the ones first, so a larger change rolls farther; the bar goes a little
//! past its new length and comes back, and turns to the color of
//! attention when the value is high.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TICKER_MS, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// One measured value: what it is, its unit, and how many columns its
/// number takes.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Metric<'a> {
    pub label: &'a str,
    pub unit: &'a str,
    pub cols: usize,
}

/// A value as shown: its number and how full its bar is (0.0 to 1.0).
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Value<'a> {
    pub number: &'a str,
    pub fill: f32,
    pub high: bool,
}

/// How long the bar takes to turn to the color of attention.
const HUE_MS: u64 = 500;

/// One metric's line in `r`: the value changing from `from` to `to`,
/// `since_ms` ago (`None`: at rest at `to`).
pub(in super::super) fn draw_metric(
    surface: &mut Surface<'_>,
    r: ShellRect,
    metric: &Metric<'_>,
    from: &Value<'_>,
    to: &Value<'_>,
    since_ms: Option<u64>,
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    let label_w = scaled(&th, 124);
    let _ = paint::text(
        surface,
        r.x,
        th.text_top(cy, 12),
        th.text(12, th.ink_soft),
        metric.label,
        label_w - scaled(&th, 8),
    );
    let unit_style = th.text(11, th.ink_faint);
    let unit_w = paint::measure(metric.unit, unit_style);
    let number_style = th.text(13, th.ink);
    let number_w = kit::ticker_width(number_style, metric.cols);
    let right = r.right();
    let _ = paint::text(
        surface,
        right - unit_w,
        th.text_top(cy, 11),
        unit_style,
        metric.unit,
        unit_w + 1,
    );
    let number_right = right - unit_w - scaled(&th, 4);
    kit::ticker(
        surface,
        number_right,
        th.text_top(cy, 13),
        number_style,
        from.number,
        to.number,
        metric.cols,
        since_ms,
        TICKER_MS,
    );
    // The bar between the words and the number.
    let bar = ShellRect {
        x: r.x + label_w,
        y: cy - scaled(&th, 2),
        w: (number_right - number_w - scaled(&th, 12) - r.x - label_w).max(0),
        h: scaled(&th, 5),
    };
    paint::fill_round_rect(surface, bar, scaled(&th, 3), th.line, 18);
    let (fill, color) = match since_ms {
        Some(since) => {
            let t = ease_spring(super::super::motion::progress(since, BAR_MS));
            let hue = super::super::motion::progress(since, HUE_MS);
            (
                super::super::motion::lerp(from.fill, to.fill, t),
                paint::mix(hue_of(&th, from.high), hue_of(&th, to.high), hue),
            )
        }
        None => (to.fill, hue_of(&th, to.high)),
    };
    let w = libm::roundf(bar.w as f32 * fill.clamp(0.0, 1.0)) as i32;
    if w > 0 {
        paint::fill_round_rect(surface, ShellRect { w, ..bar }, scaled(&th, 3), color, 255);
    }
}

fn hue_of(th: &ShellThemeV1, high: bool) -> Rgb {
    if high { th.attention } else { th.ok }
}

/// True while a change `since_ms` ago of a number of `cols` columns moves.
pub(in super::super) fn metric_moving(cols: usize, since_ms: u64) -> bool {
    kit::ticker_rolling(cols, since_ms, TICKER_MS) || since_ms < BAR_MS
}

// ---- the sample -------------------------------------------------------------------

/// The sample's metrics, quiet and busy. The rate of accept4 is the one the
/// design measured; the share of a core is an example.
const METRICS: [(Metric<'static>, Value<'static>, Value<'static>); 2] = [
    (
        Metric {
            label: "displayos の CPU",
            unit: "コア",
            cols: 4,
        },
        Value {
            number: "0.01",
            fill: 0.02,
            high: false,
        },
        Value {
            number: "0.90",
            fill: 0.90,
            high: true,
        },
    ),
    (
        Metric {
            label: "accept4（毎秒）",
            unit: "回",
            cols: 5,
        },
        Value {
            number: "0",
            fill: 0.02,
            high: false,
        },
        Value {
            number: "5,000",
            fill: 0.84,
            high: true,
        },
    ),
];

const SWITCH: Words<'static> = Words {
    ready: "切り替える",
    working: "切り替える",
    done: "切り替える",
    failed: "切り替える",
};

fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), line_h(th) * 2)
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), line_h(th) * 2 + scaled(th, 34))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = super::super::super::widgets::button_width(th, SWITCH.ready);
    let h = scaled(th, 26);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w,
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    // Quiet at rest; the busy state rolls from quiet to busy. The sample to
    // try goes the way it was switched.
    let (busy, was_busy, since) = if look.trying {
        let since = (look.value_since_ms != super::super::REST && look.clock_ms != 0)
            .then_some(look.value_since_ms);
        (look.value == 1, look.was == 1, since)
    } else if look.state == ShellPartStateV1::Running {
        (true, false, (!look.at_rest_now()).then_some(look.since_ms))
    } else {
        (false, false, None)
    };
    for (at, (metric, quiet, loud)) in METRICS.iter().enumerate() {
        let line = ShellRect {
            y: r.y + at as i32 * line_h(&th),
            h: line_h(&th),
            ..r
        };
        let to = if busy { loud } else { quiet };
        let from = if was_busy { loud } else { quiet };
        draw_metric(surface, line, metric, from, to, since);
    }
    if look.trying {
        let mut one = *look;
        one.state = ShellPartStateV1::Idle;
        button::draw_button(
            surface,
            button_rect(&th, r),
            &one,
            ButtonLevel::Quiet,
            &SWITCH,
            0.0,
            0,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.clock_ms != 0
            && look.value_since_ms != super::super::REST
            && metric_moving(5, look.value_since_ms);
    }
    look.state == ShellPartStateV1::Running && look.moves() && metric_moving(5, look.since_ms)
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(button_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued(1 - tried.value.min(1), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "number-ticker",
    group: ShellPartGroupV1::Effects,
    name: "桁ごとに回る数字",
    role: "測った値が変わると、桁ごとに数字が回って新しい値になる。棒は少し行きすぎてから止まり、高い値では注意の色になる",
    status: ShellPartStatusV1::Done,
    states: &[ShellPartStateV1::Idle, ShellPartStateV1::Running],
    size,
    draw,
    moving,
    play_ms: TICKER_MS + 4 * 45 + BAR_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

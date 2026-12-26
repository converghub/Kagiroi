//! breakdown-chart（内訳の図）: what a whole is made of, an item a row,
//! compared by the length of their bars on one scale with its unit. Each
//! bar is cut in two: the part of its own (plain) and the part it shares
//! with other items (striped), so the bars say where room would be won.
//! Switched to the parts of their own, the bars take their new lengths on
//! a spring and the scale narrows to what they reach. Pointed at, an item
//! is lit and its exact numbers are written under the bars.
//!
//! The sample is measured (2026-12-08): the unpacked size of the packages
//! of the Chromium image, and how much of each is files no other copy has.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// One item: its name, its whole and the part of its own, in bytes (as
/// readings, so that one can be missing).
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Item<'a> {
    pub name: &'a str,
    pub whole: Reading,
    pub own: Reading,
    pub bytes: u64,
    pub own_bytes: u64,
    pub files: u32,
}

/// What the bars show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Measure {
    /// The whole, the shared part striped.
    Whole,
    /// Only the part of its own.
    Own,
}

/// How the chart shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Look {
    pub measure: Measure,
    /// The measure it changes from, `since` ago.
    pub was: Option<(Measure, u64)>,
    /// The item pointed at, and how far its light has come.
    pub chosen: Option<(usize, f32)>,
}

const MB: f32 = 1_000_000.0;

fn scale_of(measure: Measure) -> Scale {
    match measure {
        Measure::Whole => Scale::new(0.0, 1_200.0, 300.0),
        Measure::Own => Scale::new(0.0, 400.0, 100.0),
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

/// Where the bars are.
fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 108),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 108) - scaled(th, 52),
        h: row_h(th) * rows as i32,
    }
}

/// The chart of `items` in `r`.
pub(in super::super) fn draw_breakdown(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    items: &[Item<'_>],
    how: &Look,
    line: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let color = series(&th);
    // The title and what the two fills mean.
    let cy = r.y + scaled(&th, 7);
    let keys = [
        (Key::Area(Fill::Solid), "固有"),
        (Key::Area(Fill::Stripes), "ほかと同じ"),
    ];
    let mut x = r.right();
    for (k, (key, name)) in keys.iter().enumerate().rev() {
        x -= plot::entry_w(&th, *key, name);
        let shown = if k == 1 { stripes_shown(how) } else { 1.0 };
        let _ = plot::entry(
            surface,
            r,
            x,
            cy,
            *key,
            color,
            name,
            ground,
            0.35 + 0.65 * shown,
        );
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
    // The scale, from the one it was to the one it is.
    let t = how
        .was
        .map_or(1.0, |(_, since)| plot::bar_t(Some(since)).clamp(0.0, 1.0));
    let to = scale_of(how.measure);
    let from = how.was.map_or(to, |(m, _)| scale_of(m));
    let scale = Scale::new(0.0, plot::lerp(from.hi, to.hi, t), to.step);
    let plot_r = plot_rect(&th, r, items.len());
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
        "MB",
        false,
    );
    let rh = row_h(&th);
    let bar_t = how
        .was
        .map(|(_, since)| plot::bar_t(Some(since)))
        .unwrap_or(1.0);
    for (k, item) in items.iter().enumerate() {
        let cy = plot_r.y + rh * k as i32 + rh / 2;
        let band = ShellRect {
            x: r.x,
            y: cy - rh / 2,
            w: r.w,
            h: rh,
        };
        let lit = how
            .chosen
            .filter(|(at, _)| *at == k)
            .map_or(0.0, |(_, l)| l);
        if lit > 0.0 {
            paint::fill_round_rect(surface, band, scaled(&th, 4), th.line, (22.0 * lit) as u8);
        }
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 8),
                ..band
            },
            r.x,
            cy,
            plot::digits(&th, 11, th.ink),
            item.name,
        );
        let x_of = |v: f32| scale.at(v, plot_r.x as f32, (plot_r.right() - 1) as f32);
        let (Some(whole), Some(own)) = (item.whole.value(), item.own.value()) else {
            let missing = if item.whole.value().is_none() {
                item.whole
            } else {
                item.own
            };
            let size = scaled(&th, 11) as f32;
            plot::missing(
                surface,
                missing,
                plot_r.x as f32 + size / 2.0 + 2.0,
                cy as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            let _ = plot::words(
                surface,
                band,
                plot_r.x + size as i32 + scaled(&th, 8),
                cy,
                plot::note(&th, th.ink_faint),
                plot::missing_words(missing),
            );
            continue;
        };
        let value_of = |m: Measure| match m {
            Measure::Whole => whole / MB,
            Measure::Own => own / MB,
        };
        let shown = plot::lerp(
            how.was.map_or(value_of(how.measure), |(m, _)| value_of(m)),
            value_of(how.measure),
            bar_t,
        )
        .max(0.0);
        let own_shown = (own / MB).min(shown);
        let bar = ShellRect {
            x: plot_r.x,
            y: cy - scaled(&th, 5),
            w: 0,
            h: scaled(&th, 10),
        };
        let own_end = libm::roundf(x_of(own_shown)) as i32;
        let end = libm::roundf(x_of(shown)).min(plot_r.right() as f32) as i32;
        plot::fill(
            surface,
            ShellRect {
                w: (own_end - bar.x).max(1),
                ..bar
            },
            Fill::Solid,
            color,
            1.0,
        );
        if end > own_end + 1 {
            plot::fill(
                surface,
                ShellRect {
                    x: own_end + 1,
                    w: end - own_end - 1,
                    ..bar
                },
                Fill::Stripes,
                color,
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
                (220.0 * lit) as u8,
            );
        }
        let s = plot::number(f64::from(value_of(how.measure)), 1);
        let _ = plot::words_right(
            surface,
            band,
            r.right(),
            cy,
            plot::digits(&th, 11, th.ink_soft),
            s.as_str(),
        );
    }
    let _ = plot::words(
        surface,
        r,
        r.x,
        r.bottom() - scaled(&th, 7),
        plot::note(&th, th.ink_faint),
        line,
    );
}

/// How strongly the shared parts show (they go when only the own parts do).
fn stripes_shown(how: &Look) -> f32 {
    let of = |m: Measure| if m == Measure::Whole { 1.0 } else { 0.0 };
    match how.was {
        Some((m, since)) => plot::lerp(
            of(m),
            of(how.measure),
            super::super::motion::progress(since, MOVE_MS),
        ),
        None => of(how.measure),
    }
}

/// The color of the bars.
fn series(th: &ShellThemeV1) -> Rgb {
    th.brand_low
}

/// What is written under the bars for `item`.
pub(in super::super) fn readout(item: &Item<'_>) -> ShellText {
    format::text(format_args!(
        "{}　{} バイト（固有 {}）",
        item.name,
        plot::count(item.bytes).as_str(),
        plot::count(item.own_bytes).as_str()
    ))
}

// ---- the sample -------------------------------------------------------------------

const fn item(name: &'static str, bytes: u64, own: u64, files: u32) -> Item<'static> {
    Item {
        name,
        whole: Reading::Value(bytes as f32),
        own: Reading::Value(own as f32),
        bytes,
        own_bytes: own,
        files,
    }
}

/// The Chromium image's packages, measured.
const ITEMS: [Item<'static>; 4] = [
    item("chromium-deps", 1_195_678_993, 191_240_385, 305),
    item("chromium", 372_007_935, 372_007_935, 39),
    item("linux-base", 286_128_686, 271_184_711, 10_498),
    item("dawn-fonts-noto-jp", 4_539_748, 4_539_748, 3),
];

const TITLE: &str = "パッケージの展開後の大きさ";
const NOTE: &str = "Chromium の像の 4 つ（実測）";

const CHIPS: [&str; 2] = ["展開した大きさ", "固有の分だけ"];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 20) + row_h(th) * 4 + scaled(th, 34),
    )
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 26))
}

fn measure_of(value: u16) -> Measure {
    if value & 1 == 0 {
        Measure::Whole
    } else {
        Measure::Own
    }
}

fn shown(look: &PartLook) -> ([Item<'static>; 4], Look, ShellText) {
    let mut items = ITEMS;
    let mut how = Look {
        measure: Measure::Whole,
        was: None,
        chosen: None,
    };
    let mut line = format::plain(NOTE);
    if look.trying {
        how.measure = measure_of(look.value);
        if let Some(since) = plot::value_since(look).filter(|_| measure_of(look.was) != how.measure)
        {
            how.was = Some((measure_of(look.was), since));
        }
        let chosen = usize::from(look.value >> 1 & 0b111);
        if chosen > 0 {
            let lit = if look.was >> 1 & 0b111 == look.value >> 1 & 0b111 {
                1.0
            } else {
                look.value_out(TOUCH_MS)
            };
            how.chosen = Some((chosen - 1, lit));
            line = readout(&items[chosen - 1]);
        }
        return (items, how, line);
    }
    match look.state {
        ShellPartStateV1::Hover => {
            how.chosen = Some((0, look.out(0, TOUCH_MS)));
            line = readout(&items[0]);
        }
        ShellPartStateV1::Running => {
            items[3].whole = Reading::Pending;
            items[3].own = Reading::Pending;
            line = format::plain("dawn-fonts-noto-jp の大きさを数えています");
        }
        ShellPartStateV1::Failed => {
            items[0].whole = Reading::Failed;
            items[0].own = Reading::Failed;
            line = format::plain("chromium-deps の中身を読めませんでした");
        }
        _ => {}
    }
    (items, how, line)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        if look.state == ShellPartStateV1::Disabled && !look.trying {
            let _ = plot::words(
                surface,
                body,
                body.x,
                body.y + scaled(&th, 7),
                th.text(12, th.ink_soft),
                TITLE,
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
                "まだ像を組んでいません",
            );
            return;
        }
        let (items, how, line) = shown(look);
        draw_breakdown(surface, body, TITLE, &items, &how, line.as_str(), look);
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
    let plot_r = plot_rect(th, body, ITEMS.len());
    for k in 0..ITEMS.len() as i32 {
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
            let chosen = v >> 1 & 0b111;
            (v & 1) | if chosen == k { 0 } else { k << 1 }
        }
    };
    (next != v).then(|| tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "breakdown-chart",
    group: ShellPartGroupV1::Charts,
    name: "内訳の図",
    role: "内訳を項目ごとの横の棒で比べる（パッケージごとの展開後の大きさ）。ほかと同じファイルの分を斜線で分ける",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: BAR_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

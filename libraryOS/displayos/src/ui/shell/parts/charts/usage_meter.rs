//! usage-meter（使用量の棒）: how much of a limit is used, as one bar on a
//! scale with its unit: the rootfs against its 1 GiB. The bar takes a new
//! amount on a spring and the digits roll; the scale widens to hold an
//! amount past the limit, whose part beyond it is striped and refused.
//! Under eight tenths the bar is the color of what is in order, above it
//! the color of attention; the number and the room left say it in words.
//!
//! The sample's amounts are measured (pkg-p2, 2026-12-08): the image built
//! from the store for the development branch, the Chromium image built
//! from the store alone, and everything put into the rootfs, which the
//! composer refused.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading, Scale};

/// One meter: what is measured, the limit, the unit its scale is drawn in
/// (bytes a unit) and the step of its ticks in that unit.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Meter<'a> {
    pub label: &'a str,
    pub limit: u64,
    pub limit_words: &'a str,
    pub unit: &'a str,
    pub per_unit: u64,
    pub step: f32,
}

/// What a meter shows: the amount (`Reading::Value` in bytes, as `f32` only
/// for drawing; the exact amount is `bytes`), and what it is of.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Amount<'a> {
    pub reading: Reading,
    pub bytes: u64,
    pub of: &'a str,
}

/// Where the color turns to attention, of the limit.
pub(in super::super) const HIGH: f32 = 0.8;

/// The highest value a scale holds for `bytes` against `limit`, in the
/// meter's unit: the limit, or the next step past an amount over it.
fn scale_hi(meter: &Meter<'_>, bytes: u64) -> f32 {
    let limit = meter.limit as f32 / meter.per_unit as f32;
    let v = bytes as f32 / meter.per_unit as f32;
    if v <= limit {
        limit
    } else {
        libm::ceilf(v / meter.step) * meter.step
    }
}

/// The meter in `r`: the amount `now`, come from `was` `since` ago (`None`:
/// at rest). `why` is said where the amount is missing.
pub(in super::super) fn draw_meter(
    surface: &mut Surface<'_>,
    r: ShellRect,
    meter: &Meter<'_>,
    was: &Amount<'_>,
    now: &Amount<'_>,
    since: Option<u64>,
    why: &str,
    look: &PartLook,
) {
    let th = surface.th;
    let row = |k: usize| r.y + scaled(&th, [8, 30, 48, 68][k]);
    // What it is, and the amount in bytes.
    let label_w = plot::words(
        surface,
        r,
        r.x,
        row(0),
        th.text(12, th.ink_soft),
        meter.label,
    );
    let bytes_style = plot::digits(&th, 12, th.ink);
    let unit_w = paint::text_right(
        surface,
        r.right(),
        plot::top(&th, row(0), 11),
        plot::note(&th, th.ink_faint),
        "バイト",
        r.w,
    );
    let numbers_right = r.right() - unit_w - scaled(&th, 4);
    let new_text = bytes_text(now);
    let old_text = bytes_text(was);
    let cols = new_text.as_str().len().max(old_text.as_str().len()).max(1);
    let numbers_w = paint::measure("0", bytes_style) * cols as i32;
    match now.reading {
        Reading::Value(_) => kit::ticker(
            surface,
            numbers_right,
            plot::top(&th, row(0), 12),
            bytes_style,
            old_text.as_str(),
            new_text.as_str(),
            cols,
            since,
            TICKER_MS,
        ),
        _ => {
            let _ = plot::words_right(
                surface,
                r,
                numbers_right,
                row(0),
                plot::note(&th, th.ink_dim),
                "—",
            );
        }
    }
    let of_x = r.x + label_w + scaled(&th, 8);
    let _ = plot::words(
        surface,
        ShellRect {
            w: (numbers_right - numbers_w - scaled(&th, 8) - r.x).max(0),
            ..r
        },
        of_x,
        row(0),
        plot::note(&th, th.ink_faint),
        now.of,
    );
    // The scale: the limit, or past it to hold the amount; it moves with
    // the bar.
    let t = plot::bar_t(since);
    let hi_was = scale_hi(
        meter,
        if was.reading.value().is_some() {
            was.bytes
        } else {
            meter.limit
        },
    );
    let hi_now = scale_hi(
        meter,
        if now.reading.value().is_some() {
            now.bytes
        } else {
            meter.limit
        },
    );
    let hi = plot::lerp(hi_was, hi_now, t.clamp(0.0, 1.0));
    let scale = Scale::new(0.0, hi, meter.step);
    let pct_style = plot::digits(&th, 12, th.ink);
    let pct_w = paint::measure("000.0%", pct_style);
    let track = ShellRect {
        x: r.x,
        y: row(1) - scaled(&th, 4),
        w: r.w - pct_w - scaled(&th, 10),
        h: scaled(&th, 8),
    };
    let radius = track.h / 2;
    paint::fill_round_rect(
        surface,
        track,
        radius,
        th.line,
        plot::grid_alpha(&th).saturating_mul(2),
    );
    let limit_v = meter.limit as f32 / meter.per_unit as f32;
    let x_of = |v: f32| libm::roundf(scale.at(v, track.x as f32, track.right() as f32)) as i32;
    let limit_x = x_of(limit_v);
    let value_of = |a: &Amount<'_>| {
        a.reading
            .value()
            .map(|_| a.bytes as f32 / meter.per_unit as f32)
    };
    let from = value_of(was).unwrap_or(0.0);
    match value_of(now) {
        Some(to) => {
            let v = plot::lerp(from, to, t).max(0.0);
            let share = v / limit_v;
            let color = paint::mix(hue(&th, from / limit_v), hue(&th, share), t.clamp(0.0, 1.0));
            let end = x_of(v).min(track.right());
            let within = end.min(limit_x);
            if within > track.x {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        w: within - track.x,
                        ..track
                    },
                    radius,
                    color,
                    255,
                );
            }
            if end > limit_x {
                // Past the limit: striped, and refused.
                plot::fill(
                    surface,
                    ShellRect {
                        x: limit_x,
                        w: end - limit_x,
                        ..track
                    },
                    Fill::Stripes,
                    th.attention,
                    1.0,
                );
            }
            let pct = format::text(format_args!(
                "{}%",
                plot::number(f64::from(share * 100.0), 1).as_str()
            ));
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                row(1),
                plot::digits(&th, 12, if share >= HIGH { th.attention } else { th.ink }),
                pct.as_str(),
            );
        }
        None => {
            let size = scaled(&th, 12) as f32;
            plot::missing(
                surface,
                now.reading,
                track.x as f32 + size / 2.0 + 2.0,
                (track.y + track.h / 2) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                row(1),
                plot::note(&th, th.ink_dim),
                "—",
            );
        }
    }
    // The limit, as a line across the track when the scale goes past it.
    if limit_x < track.right() - 1 {
        plot::vrule(
            surface,
            limit_x,
            track.y - scaled(&th, 3),
            track.bottom() + scaled(&th, 3),
            th.ink_soft,
            230,
        );
    }
    // The ticks under the track.
    plot::x_axis(
        surface,
        r,
        ShellRect {
            y: track.bottom(),
            h: 0,
            ..track
        },
        &scale,
        row(2),
        meter.unit,
        false,
    );
    for k in 0..scale.ticks() {
        let x = x_of(scale.tick(k));
        plot::vrule(
            surface,
            x,
            track.bottom() + 1,
            track.bottom() + scaled(&th, 4),
            th.line,
            plot::grid_alpha(&th).saturating_mul(2),
        );
    }
    // What is left, or how far past, and the limit.
    let limit_style = plot::note(&th, th.ink_faint);
    let limit_w = plot::words_right(
        surface,
        r,
        r.right(),
        row(3),
        limit_style,
        meter.limit_words,
    );
    let left = ShellRect {
        w: r.w - limit_w - scaled(&th, 8),
        ..r
    };
    match now.reading {
        Reading::Value(_) if now.bytes > meter.limit => {
            let over = now.bytes - meter.limit;
            let size = scaled(&th, 10) as f32;
            kit::mark(
                surface,
                r.x as f32,
                row(3) as f32 - size / 2.0,
                size,
                kit::Mark::Cross,
                if since.is_some() {
                    kit::mark_drawn(look)
                } else {
                    1.0
                },
                th.attention,
            );
            let s = format::text(format_args!(
                "上限を {} バイト超えるので組めません",
                plot::count(over).as_str()
            ));
            let _ = plot::words(
                surface,
                left,
                r.x + size as i32 + scaled(&th, 6),
                row(3),
                plot::note(&th, th.attention),
                s.as_str(),
            );
        }
        Reading::Value(_) => {
            let room = (meter.limit - now.bytes) as f64 / meter.per_unit as f64;
            let mut x = r.x;
            if look.state == ShellPartStateV1::Done && !look.trying {
                // Just built: it fits.
                let size = scaled(&th, 10) as f32;
                kit::mark(
                    surface,
                    x as f32,
                    row(3) as f32 - size / 2.0,
                    size,
                    kit::Mark::Check,
                    kit::mark_drawn(look),
                    th.ok,
                );
                x += size as i32 + scaled(&th, 5);
                let w = plot::words(
                    surface,
                    left,
                    x,
                    row(3),
                    plot::note(&th, th.ink),
                    "組めました",
                );
                x += w + scaled(&th, 8);
            }
            let s = format::text(format_args!(
                "残り {} {}",
                plot::number(room, 1).as_str(),
                meter.unit
            ));
            let _ = plot::words(
                surface,
                left,
                x,
                row(3),
                plot::note(&th, th.ink_soft),
                s.as_str(),
            );
        }
        _ => {
            let _ = plot::words(
                surface,
                left,
                r.x,
                row(3),
                plot::note(&th, th.ink_soft),
                why,
            );
        }
    }
}

/// The color of a bar `share` of its limit full.
pub(in super::super) fn hue(th: &ShellThemeV1, share: f32) -> Rgb {
    if share >= HIGH { th.attention } else { th.ok }
}

fn bytes_text(a: &Amount<'_>) -> ShellText {
    match a.reading {
        Reading::Value(_) => plot::count(a.bytes),
        _ => ShellText::EMPTY,
    }
}

/// How long a new amount takes to settle.
pub(in super::super) fn settle_ms(cols: usize) -> u64 {
    super::super::super::motion::BAR_MS.max(super::super::motion::ticker::total_ms(
        cols,
        TICKER_MS,
        super::super::super::motion::STAGGER_MS,
    ))
}

// ---- the sample -------------------------------------------------------------------

const ROOTFS: Meter<'static> = Meter {
    label: "rootfs",
    limit: 1_073_741_824,
    limit_words: "上限 1 GiB",
    unit: "MiB",
    per_unit: 1_048_576,
    step: 256.0,
};

/// The images the sample switches between, measured (pkg-p2).
const IMAGES: [(Amount<'static>, &str); 3] = [
    (
        Amount {
            reading: Reading::Value(1_057_849_416.0),
            bytes: 1_057_849_416,
            of: "置き場から組んだ像",
        },
        "今の像",
    ),
    (
        Amount {
            reading: Reading::Value(848_249_676.0),
            bytes: 848_249_676,
            of: "置き場だけの Chromium",
        },
        "置き場だけ",
    ),
    (
        Amount {
            reading: Reading::Value(1_502_440_496.0),
            bytes: 1_502_440_496,
            of: "全部を rootfs に入れた形",
        },
        "全部を rootfs",
    ),
];

const NOTHING: Amount<'static> = Amount {
    reading: Reading::Pending,
    bytes: 0,
    of: "",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 76))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 340), scaled(th, 76) + scaled(th, 28))
}

const CHIPS: [&str; 3] = [IMAGES[0].1, IMAGES[1].1, IMAGES[2].1];

fn amounts(look: &PartLook) -> (Amount<'static>, Amount<'static>, Option<u64>, &'static str) {
    if look.trying {
        let now = IMAGES[usize::from(look.value) % IMAGES.len()].0;
        let was = IMAGES[usize::from(look.was) % IMAGES.len()].0;
        return (was, now, plot::value_since(look), "");
    }
    match look.state {
        ShellPartStateV1::Running => (NOTHING, NOTHING, None, "組んでいます"),
        ShellPartStateV1::Done => (NOTHING, IMAGES[0].0, plot::since(look), ""),
        ShellPartStateV1::Failed => (IMAGES[0].0, IMAGES[2].0, plot::since(look), ""),
        ShellPartStateV1::Disabled => (
            Amount {
                reading: Reading::Absent,
                ..NOTHING
            },
            Amount {
                reading: Reading::Absent,
                ..NOTHING
            },
            None,
            "まだ組んでいません",
        ),
        _ => (IMAGES[0].0, IMAGES[0].0, None, ""),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let (was, now, since, why) = amounts(look);
        let meter = ShellRect {
            h: size(&th).1,
            ..r
        };
        draw_meter(surface, meter, &ROOTFS, &was, &now, since, why, look);
        if look.trying {
            plot::chips(
                surface,
                &plot::chip_rects(&th, r, &CHIPS),
                &CHIPS,
                usize::from(look.value) % IMAGES.len(),
                look,
                0,
            );
        }
    });
}

fn moving(look: &PartLook) -> bool {
    let settle = settle_ms(13);
    if look.trying {
        return look.value_within(settle.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(settle.max(kit::MARK_MS)),
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for rect in plot::chip_rects(th, r, &CHIPS) {
        out.push(rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let to = u16::from(control).min(IMAGES.len() as u16 - 1);
    (to != tried.value).then(|| tried.valued(to, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "usage-meter",
    group: ShellPartGroupV1::Charts,
    name: "使用量の棒",
    role: "上限に対する使用量を一本の棒で示す（rootfs の 1 GiB）。8 割を超えると注意の色、上限を超える分は斜線にして組めないことを書く",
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
    play_ms: 1_200,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

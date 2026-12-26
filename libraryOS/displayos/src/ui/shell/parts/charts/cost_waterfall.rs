//! cost-waterfall（大きさの積み上げ）: read for Kagiroi — there is no bill
//! in Kagiroi; what adds up against a limit is the size of the rootfs. Each
//! package adds a step from where the one before ended; the files shared
//! between packages, kept once, take a step back (striped); the total is a
//! bar from zero, against the 1 GiB limit drawn as a dashed line. A step
//! not known yet is a turning ring, one that could not be read a cross,
//! and after it the steps have no place and the total is not given.
//!
//! The sample is measured (2026-12-08): the read-only image built from the
//! store alone (`dd755a64`), whose rootfs is 1,057,849,416 bytes.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Reading, Scale};

/// What a step does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Add,
    Take,
    Total,
}

/// One step: its name, how many bytes, and whether it is known.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Step<'a> {
    pub name: &'a str,
    pub bytes: u64,
    pub kind: Kind,
    pub reading: Reading,
}

const MB: f64 = 1e6;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 13)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 118),
        y: r.y + scaled(th, 18),
        w: r.w - scaled(th, 118) - scaled(th, 62),
        h: row_h(th) * rows as i32,
    }
}

/// The steps in `r` on `scale`, against `limit` bytes; the total coming
/// in `since` ago; step `chosen` lit.
pub(in super::super) fn draw_steps(
    surface: &mut Surface<'_>,
    r: ShellRect,
    steps: &[Step<'_>],
    scale: &Scale,
    limit: u64,
    since: Option<u64>,
    chosen: Option<(usize, f32)>,
    title: &str,
    why: &str,
    done: bool,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let plot_r = plot_rect(&th, r, steps.len());
    let x_of = |bytes: f64| {
        scale.at(
            (bytes / MB) as f32,
            plot_r.x as f32,
            (plot_r.right() - 1) as f32,
        )
    };
    let cy = r.y + scaled(&th, 7);
    let limit_x = libm::roundf(x_of(limit as f64)) as i32;
    let limit_w = plot::words_right(
        surface,
        r,
        r.right(),
        cy,
        plot::note(&th, th.ink_faint),
        "上限 1 GiB",
    );
    let _ = plot::words(
        surface,
        ShellRect {
            w: r.w - limit_w - scaled(&th, 8),
            ..r
        },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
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
        scale,
        plot_r.bottom() + scaled(&th, 8),
        "MB",
        false,
    );
    plot::vdash(
        surface,
        limit_x,
        plot_r.y - scaled(&th, 3),
        plot_r.bottom(),
        th.ink_soft,
        210,
        scaled(&th, 3),
        scaled(&th, 2),
    );
    let rh = row_h(&th);
    let mut cum: Option<f64> = Some(0.0);
    let mut last_end: Option<i32> = None;
    let add = th.brand_low;
    for (k, step) in steps.iter().enumerate() {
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
        let name_style = if step.kind == Kind::Total {
            th.text(11, th.ink).semibold()
        } else {
            plot::note(&th, th.ink_soft)
        };
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 6),
                ..band
            },
            r.x,
            cy,
            name_style,
            step.name,
        );
        let bar_y = cy - scaled(&th, 4);
        let bar_h = scaled(&th, 8);
        // The value at the right.
        let value_right = r.right();
        match step.reading {
            Reading::Value(_) => {
                let sign = match step.kind {
                    Kind::Add => "+",
                    Kind::Take => "-",
                    Kind::Total => "",
                };
                let s = format::text(format_args!(
                    "{sign}{}",
                    plot::number(step.bytes as f64 / MB, 1).as_str()
                ));
                let color = match step.kind {
                    Kind::Total if step.bytes > limit => th.attention,
                    Kind::Total => th.ink,
                    _ => th.ink_soft,
                };
                let w = plot::words_right(
                    surface,
                    band,
                    value_right,
                    cy,
                    plot::digits(&th, 11, color),
                    s.as_str(),
                );
                if step.kind == Kind::Total && (since.is_some() || done) {
                    let size = scaled(&th, 9) as f32;
                    let (mark, mc) = if step.bytes <= limit {
                        (kit::Mark::Check, th.ok)
                    } else {
                        (kit::Mark::Cross, th.attention)
                    };
                    let drawn = if since.is_some() {
                        kit::mark_drawn(look)
                    } else {
                        1.0
                    };
                    kit::mark(
                        surface,
                        (value_right - w - scaled(&th, 4)) as f32 - size,
                        cy as f32 - size / 2.0,
                        size,
                        mark,
                        drawn,
                        mc,
                    );
                }
            }
            _ => {
                let _ = plot::words_right(
                    surface,
                    band,
                    value_right,
                    cy,
                    plot::note(&th, th.ink_dim),
                    "—",
                );
            }
        }
        // The bar.
        match (step.reading, cum) {
            (Reading::Value(_), Some(c)) => {
                let (a, b) = match step.kind {
                    Kind::Add => (c, c + step.bytes as f64),
                    Kind::Take => (c - step.bytes as f64, c),
                    Kind::Total => (0.0, step.bytes as f64),
                };
                let grow = if step.kind == Kind::Total {
                    plot::bar_t(since)
                } else {
                    1.0
                };
                let xa = libm::roundf(x_of(a)) as i32;
                let xb = libm::roundf(plot::lerp(x_of(a), x_of(b), grow)).min(plot_r.right() as f32)
                    as i32;
                let piece = ShellRect {
                    x: xa,
                    y: bar_y,
                    w: (xb - xa).max(2),
                    h: bar_h,
                };
                let (kind, color): (Fill, Rgb) = match step.kind {
                    Kind::Add => (Fill::Solid, add),
                    Kind::Take => (Fill::Stripes, th.ink_soft),
                    Kind::Total if step.bytes > limit => (Fill::Solid, th.attention),
                    Kind::Total => (Fill::Solid, th.ok),
                };
                plot::fill(surface, piece, kind, color, 1.0);
                if lit > 0.0 {
                    paint::stroke_round_rect(
                        surface,
                        kit::grown(piece, 2),
                        scaled(&th, 3),
                        look.live,
                        (230.0 * lit) as u8,
                    );
                }
                // The thin line from where the step before ended.
                if let Some(end) = last_end.filter(|_| step.kind != Kind::Total) {
                    plot::vrule(surface, end, bar_y - (rh - bar_h), bar_y, th.ink_faint, 150);
                }
                let next = match step.kind {
                    Kind::Add => c + step.bytes as f64,
                    Kind::Take => c - step.bytes as f64,
                    Kind::Total => c,
                };
                cum = Some(next);
                last_end = Some(libm::roundf(x_of(next)) as i32);
            }
            (Reading::Value(_), None) => {
                // Known, but with no place: a step before it is missing.
            }
            (other, _) => {
                let size = scaled(&th, 10) as f32;
                let x = cum.map_or(plot_r.x as f32, |c| x_of(c)) + size / 2.0 + 2.0;
                plot::missing(
                    surface,
                    other,
                    x,
                    cy as f32,
                    size,
                    look,
                    kit::mark_drawn(look),
                );
                if step.kind == Kind::Total {
                    let _ = plot::words(
                        surface,
                        ShellRect {
                            w: plot_r.right() - x as i32,
                            ..band
                        },
                        x as i32 + size as i32,
                        cy,
                        plot::note(&th, th.ink_soft),
                        why,
                    );
                }
                if step.kind != Kind::Total {
                    cum = None;
                    last_end = None;
                }
            }
        }
    }
    let _ = ground;
}

// ---- the sample -------------------------------------------------------------------

const fn step(name: &'static str, bytes: u64, kind: Kind) -> Step<'static> {
    Step {
        name,
        bytes,
        kind,
        reading: Reading::Value(bytes as f32),
    }
}

/// The read-only image built from the store alone, measured.
const STEPS: [Step<'static>; 8] = [
    step("chromium-deps", 1_195_678_993, Kind::Add),
    step("chromium", 349_273_071, Kind::Add),
    step("linux-base", 298_037_640, Kind::Add),
    step("codex", 199_290_214, Kind::Add),
    step("ほか 10 個", 16_985_939, Kind::Add),
    step("同じファイルを 1 つに", 1_005_155_235, Kind::Take),
    step("パッケージの外", 3_738_794, Kind::Add),
    step("rootfs", 1_057_849_416, Kind::Total),
];

const LIMIT: u64 = 1_073_741_824;
const SCALE: Scale = Scale::new(0.0, 2_100.0, 500.0);
const TITLE: &str = "rootfs の大きさの積み上げ";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 18) + row_h(th) * STEPS.len() as i32 + scaled(th, 18),
    )
}

fn readout(step: &Step<'_>) -> ShellText {
    let sign = match step.kind {
        Kind::Add => "+",
        Kind::Take => "-",
        Kind::Total => "",
    };
    format::text(format_args!(
        "{}　{sign}{} バイト",
        step.name,
        plot::count(step.bytes).as_str()
    ))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut steps = STEPS;
        let mut chosen = None;
        let mut title = format::plain(TITLE);
        let mut since = None;
        let mut why = "";
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                title = readout(&steps[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((5, look.out(0, TOUCH_MS)));
                    title = readout(&steps[5]);
                }
                ShellPartStateV1::Running => {
                    for s in &mut steps[5..] {
                        s.reading = Reading::Pending;
                    }
                    why = "組んでいます";
                }
                ShellPartStateV1::Done => {
                    since = plot::since(look);
                    title = format::plain("組めました。1 GiB に収まります");
                }
                ShellPartStateV1::Failed => {
                    steps[3].reading = Reading::Failed;
                    steps[7].reading = Reading::Absent;
                    why = "codex を読めず、合計は出せません";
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
                        "まだ像を組んでいません",
                    );
                    return;
                }
                _ => {}
            }
        }
        let done = look.state == ShellPartStateV1::Done && !look.trying;
        draw_steps(
            surface,
            r,
            &steps,
            &SCALE,
            LIMIT,
            since,
            chosen,
            title.as_str(),
            why,
            done,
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
    let plot_r = plot_rect(th, r, STEPS.len());
    for k in 0..STEPS.len() as i32 {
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
    id: "cost-waterfall",
    group: ShellPartGroupV1::Charts,
    name: "大きさの積み上げ",
    role: "rootfs の大きさを、パッケージごとに足し、同じファイルを 1 つにした分を引いて積み上げ、1 GiB の上限と比べる",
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

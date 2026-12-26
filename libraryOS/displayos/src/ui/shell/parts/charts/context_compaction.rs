//! context-compaction（文脈のまとめ）: how much of Claude Code's context
//! is in use after each answer, as a line on a scale of tokens, with the
//! level where old turns are summed up drawn dashed. Where they were, the
//! line drops straight down and the amounts before and after are written
//! by it. While the summing up goes on, a ring turns at the drop; when it
//! ends the line is drawn down to the new amount and on. One that failed
//! is a cross at the top, and the line stops there.
//!
//! The values are given by Claude Code; the part draws them. The sample
//! is an example of a 200,000-token window summed up at 160,000.

extern crate alloc;

use alloc::vec::Vec;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{STAGGER_MS, STROKE_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Marker, Reading, Scale};

/// The amounts after each answer, and where the summing up happened: after
/// answer `at` (from one), from `before` to `after` tokens.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Compaction {
    pub at: usize,
    pub before: u32,
    pub after: Reading,
}

/// Where the line is drawn.
fn plot_rect(th: &ShellThemeV1, r: ShellRect, scale: &Scale) -> ShellRect {
    let labels_w = plot::y_labels_w(th, scale);
    ShellRect {
        x: r.x + labels_w,
        y: r.y + scaled(th, 22),
        w: r.w - labels_w - scaled(th, 54),
        h: scaled(th, 62),
    }
}

/// The line in `r`: `amounts` (tokens) after each answer, the compaction,
/// `threshold`; the drop made `since` ago, or still going (`pending`).
pub(in super::super) fn draw_compaction(
    surface: &mut Surface<'_>,
    r: ShellRect,
    amounts: &[u32],
    shown: usize,
    c: &Compaction,
    threshold: u32,
    scale: &Scale,
    since: Option<u64>,
    chosen: f32,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let color = th.brand_low;
    let plot_r = plot_rect(&th, r, scale);
    plot::y_axis(surface, r, plot_r, scale, "", true);
    let n = amounts.len();
    let pad = scaled(&th, 6) as f32;
    let x_of = |k: f32| plot_r.x as f32 + pad + (plot_r.w as f32 - pad * 2.0) * k / (n - 1) as f32;
    let y_of = |tokens: u32| {
        scale.at(
            tokens as f32 / 1000.0,
            (plot_r.bottom() - 1) as f32,
            plot_r.y as f32,
        )
    };
    // The answers' numbers, and the level of the summing up.
    for k in [0, 4, 9, n - 1] {
        let s = format::text(format_args!("{}", k + 1));
        let _ = plot::words_mid(
            surface,
            r,
            libm::roundf(x_of(k as f32)) as i32,
            plot_r.bottom() + scaled(&th, 8),
            plot::digits(&th, 11, th.ink_faint),
            s.as_str(),
        );
    }
    let _ = plot::words(
        surface,
        r,
        plot_r.right() + scaled(&th, 6),
        plot_r.bottom() + scaled(&th, 8),
        plot::note(&th, th.ink_faint),
        "回目",
    );
    let ty = libm::roundf(y_of(threshold)) as i32;
    plot::hdash(
        surface,
        plot_r.x,
        plot_r.right(),
        ty,
        th.ink_soft,
        190,
        scaled(&th, 4),
        scaled(&th, 3),
    );
    let _ = plot::words(
        surface,
        r,
        plot_r.right() + scaled(&th, 6),
        ty,
        plot::note(&th, th.ink_faint),
        "まとめる所",
    );
    // The line up to the compaction, then down, then on.
    let drop_x = x_of(c.at as f32 - 0.5);
    let before: Vec<Option<(f32, f32)>> = (0..c.at.min(shown))
        .map(|k| Some((x_of(k as f32), y_of(amounts[k]))))
        .collect();
    plot::clipped(surface, kit::grown(plot_r, 2), |surface, by| {
        plot::line(
            surface,
            &plot::moved(&before, by),
            1.0,
            1.7,
            color,
            255,
            plot::Dash::Solid,
        );
    });
    for (x, y) in before.iter().flatten() {
        let (x, y) = (*x, *y);
        plot::marker(
            surface,
            Marker::Circle,
            x,
            y,
            scaled(&th, 5) as f32,
            color,
            false,
            ground,
            1.0,
        );
    }
    let top = (drop_x, y_of(c.before));
    let lit = chosen;
    if lit > 0.0 {
        plot::vrule(
            surface,
            libm::roundf(drop_x) as i32,
            plot_r.y,
            plot_r.bottom(),
            look.live,
            (160.0 * lit) as u8,
        );
    }
    if let Some(&Some(last)) = before.last() {
        paint::line(surface, last, top, 1.7, color, 255);
    }
    match c.after {
        Reading::Value(after) => {
            let after = after as u32;
            let t = since.map_or(1.0, |t| {
                ease_out(super::super::motion::progress(t, STROKE_MS))
            });
            let bottom = (drop_x, plot::lerp(top.1, y_of(after), t));
            plot::stroke_dashed(
                surface,
                top,
                bottom,
                1.7,
                color,
                255,
                plot::Dash::Dashed,
                0.0,
            );
            plot::marker(
                surface,
                Marker::Diamond,
                top.0,
                top.1,
                scaled(&th, 8) as f32,
                color,
                true,
                ground,
                1.0,
            );
            // The answers after it, one after another once it has landed.
            let rest: Vec<Option<(f32, f32)>> = core::iter::once(Some((drop_x, y_of(after))))
                .chain((c.at..shown).map(|k| Some((x_of(k as f32), y_of(amounts[k])))))
                .collect();
            let landed = since.map_or(1.0, |t| {
                super::super::motion::progress(t.saturating_sub(STROKE_MS), STROKE_MS)
            });
            plot::clipped(surface, kit::grown(plot_r, 2), |surface, by| {
                plot::line(
                    surface,
                    &plot::moved(&rest, by),
                    landed,
                    1.7,
                    color,
                    255,
                    plot::Dash::Solid,
                );
            });
            for k in c.at..shown {
                let grow = since.map_or(1.0, |t| {
                    let start = STROKE_MS + STAGGER_MS * 2 * (k - c.at + 1) as u64;
                    ease_spring(super::super::motion::progress(
                        t.saturating_sub(start),
                        STROKE_MS,
                    ))
                });
                plot::marker(
                    surface,
                    Marker::Circle,
                    x_of(k as f32),
                    y_of(amounts[k]),
                    scaled(&th, 5) as f32,
                    color,
                    false,
                    ground,
                    grow,
                );
            }
            // Before and after, by the drop.
            let s = format::text(format_args!(
                "{} → {}",
                plot::number(f64::from(c.before) / 1000.0, 0).as_str(),
                plot::number(f64::from(after) / 1000.0, 0).as_str()
            ));
            let style = plot::digits(&th, 11, kit::faded(ground, th.ink, t));
            let _ = plot::words(
                surface,
                r,
                libm::roundf(drop_x) as i32 + scaled(&th, 6),
                libm::roundf(y_of(after)) as i32 - scaled(&th, 10),
                style,
                s.as_str(),
            );
        }
        other => {
            let size = scaled(&th, 11) as f32;
            plot::missing(
                surface,
                other,
                drop_x + size * 0.8,
                top.1,
                size,
                look,
                kit::mark_drawn(look),
            );
        }
    }
}

// ---- the sample -------------------------------------------------------------------

/// The context after each answer (an example, thousands of tokens).
const AMOUNTS: [u32; 14] = [
    18_000, 31_000, 44_000, 52_000, 71_000, 88_000, 104_000, 121_000, 139_000, 163_000, 34_000,
    46_000, 59_000, 70_000,
];

const COMPACTION: Compaction = Compaction {
    at: 10,
    before: 163_000,
    after: Reading::Value(29_000.0),
};

const SCALE: Scale = Scale::new(0.0, 200.0, 50.0);
const THRESHOLD: u32 = 160_000;
const TITLE: &str = "文脈の量（千トークン、応答ごと）";

const SUM: Words<'static> = Words {
    ready: "まとめる",
    working: "まとめています",
    done: "まとめる",
    failed: "まとめる",
};
const AGAIN: Words<'static> = Words {
    ready: "前に戻す",
    ..SUM
};
const WORK_MS: u64 = 900;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 112))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 112) + scaled(th, 30))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w: button::width(th, &SUM).max(button::width(th, &AGAIN)),
        h,
    }
}

fn readout() -> ShellText {
    format::text(format_args!(
        "10 回目のあとでまとめた　{} → {} トークン",
        plot::count(u64::from(COMPACTION.before)).as_str(),
        plot::count(29_000).as_str()
    ))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let _ = plot::words(
            surface,
            body,
            body.x,
            body.y + scaled(&th, 7),
            th.text(12, th.ink_soft),
            TITLE,
        );
        let mut c = COMPACTION;
        let mut shown = AMOUNTS.len();
        let mut since = None;
        let mut chosen = 0.0;
        let mut line = format::plain("163,000 から 29,000 トークンに減った");
        let mut warn = false;
        // The sample to try: 0 before the summing up, 1 after it.
        let state = if look.trying {
            match (look.value, look.state) {
                (_, ShellPartStateV1::Running) => ShellPartStateV1::Running,
                (1, ShellPartStateV1::Done) if plot::since(look).is_some() => {
                    ShellPartStateV1::Done
                }
                (1, _) => ShellPartStateV1::Idle,
                _ => ShellPartStateV1::Disabled,
            }
        } else {
            look.state
        };
        match state {
            ShellPartStateV1::Hover => {
                chosen = look.out(0, TOUCH_MS);
                line = readout();
            }
            ShellPartStateV1::Running => {
                c.after = Reading::Pending;
                shown = c.at;
                line = format::plain("古い会話をまとめています");
            }
            ShellPartStateV1::Done => {
                since = plot::since(look);
                line = format::plain("まとめました。134,000 トークン減った");
            }
            ShellPartStateV1::Failed => {
                c.after = Reading::Failed;
                shown = c.at;
                line = format::plain("まとめられませんでした。窓が足りなくなります");
                warn = true;
            }
            ShellPartStateV1::Disabled if look.trying => {
                // Before the summing up: the context nears the level.
                c.after = Reading::Absent;
                shown = c.at;
                line = format::plain("まとめる所を越えました");
                warn = true;
            }
            ShellPartStateV1::Disabled => {
                plot::nothing(
                    surface,
                    ShellRect {
                        x: body.x,
                        y: body.y + scaled(&th, 18),
                        w: body.w,
                        h: body.h - scaled(&th, 20),
                    },
                    "値がありません",
                    "Claude が動いていません",
                );
                return;
            }
            _ => {}
        }
        draw_compaction(
            surface, body, &AMOUNTS, shown, &c, THRESHOLD, &SCALE, since, chosen, look,
        );
        let cy = body.bottom() - scaled(&th, 6);
        let tag_w = plot::example_w(&th);
        plot::example_tag(
            surface,
            ShellRect {
                y: cy - scaled(&th, 15) / 2,
                h: scaled(&th, 15),
                ..body
            },
            look.ground,
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: body.w - tag_w - scaled(&th, 8),
                ..body
            },
            body.x,
            cy,
            plot::note(&th, if warn { th.attention } else { th.ink_faint }),
            line.as_str(),
        );
        if look.trying {
            let mut one = *look;
            one.state = if look.state == ShellPartStateV1::Running {
                ShellPartStateV1::Running
            } else {
                ShellPartStateV1::Idle
            };
            let words = if look.value == 1 && look.state != ShellPartStateV1::Running {
                &AGAIN
            } else {
                &SUM
            };
            button::draw_button(
                surface,
                button_rect(&th, r),
                &one,
                ButtonLevel::Quiet,
                words,
                look.progress(0, WORK_MS),
                0,
            );
        }
    });
}

/// How long the drop and the answers after it take to land.
const LAND_MS: u64 = STROKE_MS * 2 + STAGGER_MS * 2 * 4 + STROKE_MS;

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(LAND_MS),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => look.trying && look.value_within(TOUCH_MS),
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state != ShellPartStateV1::Running {
        out.push(button_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match (tried.value, look.state) {
        (_, ShellPartStateV1::Running) => None,
        (1, _) => Some(ShellPartsTryV1::start(tried.part, now_ms).valued(0, now_ms)),
        _ => Some(
            tried
                .valued(1, now_ms)
                .going(ShellPartStateV1::Running, now_ms),
        ),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "context-compaction",
    group: ShellPartGroupV1::Charts,
    name: "文脈のまとめ",
    role: "応答ごとの文脈の量を線で示し、古い会話をまとめた時と、その前後の量を書く。まとめると線がまっすぐ下がる",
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
    play_ms: LAND_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

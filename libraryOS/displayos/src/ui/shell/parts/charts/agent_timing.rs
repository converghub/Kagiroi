//! agent-timing（エージェントの時間）: the stages of one piece of an
//! agent's work on a time axis, a stage a row from when it began to when
//! it ended, filled by who spent the time (the guest's Claude Code, the
//! host's Claude, waiting for the person) and named in a legend. The
//! stage at work grows with the time that has passed, and its seconds go
//! on; stages not reached have no bar. One that failed is a cross, and the
//! work stops there. Pointed at, a stage is lit and its times written.
//!
//! The sample is an example of a fix asked for in the evening (find,
//! ask, build, compare in a cloned VM, wait for the person, swap); the
//! swap's 1.479 s is the measured time until the new version was known
//! well (live-swap, 2026-12-08).

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::TOUCH_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// Who spends a stage's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Who {
    Guest,
    Host,
    Person,
}

impl Who {
    pub(in super::super) const ALL: [Self; 3] = [Self::Guest, Self::Host, Self::Person];

    pub(in super::super) const fn name(self) -> &'static str {
        match self {
            Self::Guest => "ゲスト",
            Self::Host => "ホスト",
            Self::Person => "本人を待つ",
        }
    }

    pub(in super::super) const fn fill(self) -> Fill {
        match self {
            Self::Guest => Fill::Solid,
            Self::Host => Fill::Dots,
            Self::Person => Fill::Stripes,
        }
    }

    pub(in super::super) fn color(self, th: &ShellThemeV1) -> Rgb {
        match self {
            Self::Guest => th.brand_low,
            Self::Host => th.ink_soft,
            Self::Person => th.ink_faint,
        }
    }
}

/// One stage: its name, who spends it, when it began (seconds from the
/// start of the work) and how long it took.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Stage<'a> {
    pub name: &'a str,
    pub who: Who,
    pub start: f32,
    pub took: Reading,
}

/// How long `s` seconds is, in words: "40 秒", "1.5 秒", "3 分 15 秒".
pub(in super::super) fn duration(s: f32) -> ShellText {
    if s < 10.0 {
        format::text(format_args!(
            "{} 秒",
            plot::number(f64::from(s), 1).as_str()
        ))
    } else if s < 60.0 {
        format::text(format_args!("{} 秒", libm::roundf(s) as u32))
    } else {
        let s = libm::roundf(s) as u32;
        format::text(format_args!("{} 分 {} 秒", s / 60, s % 60))
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 13)
}

fn plot_rect(th: &ShellThemeV1, r: ShellRect, rows: usize) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 62),
        y: r.y + scaled(th, 20),
        w: r.w - scaled(th, 62) - scaled(th, 66),
        h: row_h(th) * rows as i32,
    }
}

/// The stages in `r` on `scale` (minutes); the stage at work (`Pending`)
/// has taken `working` seconds so far; stages after one not ended have
/// not begun.
pub(in super::super) fn draw_stages(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    stages: &[Stage<'_>],
    scale: &Scale,
    working: f32,
    chosen: Option<(usize, f32)>,
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let mut x = r.right();
    for who in Who::ALL.iter().rev() {
        let key = Key::Area(who.fill());
        x -= plot::entry_w(&th, key, who.name());
        let _ = plot::entry(
            surface,
            r,
            x,
            cy,
            key,
            who.color(&th),
            who.name(),
            ground,
            1.0,
        );
        x -= scaled(&th, 10);
    }
    let _ = plot::words(
        surface,
        ShellRect { w: x - r.x, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    let plot_r = plot_rect(&th, r, stages.len());
    let x_of = |sec: f32| {
        scale.at(
            (sec / 60.0).clamp(scale.lo, scale.hi),
            plot_r.x as f32,
            (plot_r.right() - 1) as f32,
        )
    };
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
        "分",
        false,
    );
    let rh = row_h(&th);
    let mut begun = true;
    for (k, stage) in stages.iter().enumerate() {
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
        let name_color = if begun { th.ink } else { th.ink_dim };
        let _ = plot::words(
            surface,
            ShellRect {
                w: plot_r.x - r.x - scaled(&th, 6),
                ..band
            },
            r.x,
            cy,
            plot::note(&th, name_color),
            stage.name,
        );
        let value_x = plot_r.right() + scaled(&th, 8);
        if !begun {
            let _ = plot::words(
                surface,
                band,
                value_x,
                cy,
                plot::note(&th, th.ink_dim),
                "まだ",
            );
            continue;
        }
        let bar = |surface: &mut Surface<'_>, took: f32| {
            let xa = libm::roundf(x_of(stage.start)) as i32;
            let xb = libm::roundf(x_of(stage.start + took)) as i32;
            let piece = ShellRect {
                x: xa,
                y: cy - scaled(&th, 4),
                w: (xb - xa).max(2),
                h: scaled(&th, 8),
            };
            plot::fill(surface, piece, stage.who.fill(), stage.who.color(&th), 1.0);
            if lit > 0.0 {
                paint::stroke_round_rect(
                    surface,
                    kit::grown(piece, 2),
                    scaled(&th, 3),
                    look.live,
                    (230.0 * lit) as u8,
                );
            }
            piece
        };
        match stage.took {
            Reading::Value(took) => {
                let _ = bar(surface, took);
                let s = duration(took);
                let _ = plot::words(
                    surface,
                    band,
                    value_x,
                    cy,
                    plot::digits(&th, 11, th.ink_soft),
                    s.as_str(),
                );
            }
            Reading::Pending => {
                // At work: as long as it has taken so far.
                let piece = bar(surface, working);
                let size = scaled(&th, 10) as f32;
                plot::missing(
                    surface,
                    Reading::Pending,
                    piece.right() as f32 + size / 2.0 + 3.0,
                    cy as f32,
                    size,
                    look,
                    1.0,
                );
                let s = duration(working);
                let _ = plot::words(
                    surface,
                    band,
                    value_x,
                    cy,
                    plot::digits(&th, 11, th.ink),
                    s.as_str(),
                );
                begun = false;
            }
            other => {
                let size = scaled(&th, 10) as f32;
                plot::missing(
                    surface,
                    other,
                    x_of(stage.start) + size / 2.0 + 1.0,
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
                    plot::note(&th, th.attention),
                    plot::missing_words(other),
                );
                begun = false;
            }
        }
    }
}

// ---- the sample -------------------------------------------------------------------

const fn stage(name: &'static str, who: Who, start: f32, took: f32) -> Stage<'static> {
    Stage {
        name,
        who,
        start,
        took: Reading::Value(took),
    }
}

/// An example of one fix; the swap's time is measured (live-swap).
const STAGES: [Stage<'static>; 6] = [
    stage("調べる", Who::Guest, 0.0, 40.0),
    stage("頼む", Who::Guest, 40.0, 15.0),
    stage("ビルド", Who::Host, 55.0, 195.0),
    stage("比べる", Who::Host, 250.0, 140.0),
    stage("確認待ち", Who::Person, 390.0, 450.0),
    stage("入れ替え", Who::Guest, 840.0, 1.479),
];

const SCALE: Scale = Scale::new(0.0, 15.0, 5.0);
const TITLE: &str = "accept4 の空回りを直す";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        scaled(th, 20) + row_h(th) * STAGES.len() as i32 + scaled(th, 32),
    )
}

fn readout(stage: &Stage<'_>) -> ShellText {
    match stage.took {
        Reading::Value(t) => format::text(format_args!(
            "{}　{}　{} から {}",
            stage.name,
            stage.who.name(),
            duration(stage.start).as_str(),
            duration(t).as_str()
        )),
        other => format::text(format_args!(
            "{}　{}",
            stage.name,
            plot::missing_words(other)
        )),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let mut stages = STAGES;
        let mut chosen = None;
        let mut working = 0.0;
        let total: f32 = STAGES.iter().filter_map(|s| s.took.value()).sum();
        let mut line = format::text(format_args!(
            "合計 {}（例。入れ替えの時間は実測）",
            duration(total).as_str()
        ));
        let mut mark = None;
        if look.trying {
            let k = usize::from(look.value);
            if k > 0 {
                let lit = if look.was == look.value {
                    1.0
                } else {
                    look.value_out(TOUCH_MS)
                };
                chosen = Some((k - 1, lit));
                line = readout(&stages[k - 1]);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((4, look.out(0, TOUCH_MS)));
                    line = readout(&stages[4]);
                }
                ShellPartStateV1::Running => {
                    stages[3].took = Reading::Pending;
                    let elapsed = if look.clock_ms != 0 && !look.at_rest_now() {
                        look.since_ms / 1000
                    } else {
                        0
                    };
                    working = 112.0 + elapsed as f32;
                    line = format::plain("複製した VM で、基準と候補を比べています");
                }
                ShellPartStateV1::Done => {
                    mark = Some(kit::Mark::Check);
                    line = format::text(format_args!(
                        "直しました。合計 {}、再起動なし",
                        duration(total).as_str()
                    ));
                }
                ShellPartStateV1::Failed => {
                    stages[3].took = Reading::Failed;
                    mark = Some(kit::Mark::Cross);
                    line = format::plain("複製した VM で不合格。候補は入れていません");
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
                        "まだ作業をしていません",
                    );
                    return;
                }
                _ => {}
            }
        }
        draw_stages(surface, r, TITLE, &stages, &SCALE, working, chosen, look);
        let cy = r.bottom() - scaled(&th, 7);
        let mut x = r.x;
        if let Some(mark) = mark {
            let size = scaled(&th, 10) as f32;
            let color = if mark == kit::Mark::Check {
                th.ok
            } else {
                th.attention
            };
            kit::mark(
                surface,
                x as f32,
                cy as f32 - size / 2.0,
                size,
                mark,
                kit::mark_drawn(look),
                color,
            );
            x += size as i32 + scaled(&th, 5);
        }
        let tag_w = plot::example_w(&th);
        plot::example_tag(
            surface,
            ShellRect {
                y: cy - scaled(&th, 15) / 2,
                h: scaled(&th, 15),
                ..r
            },
            look.ground,
        );
        let _ = plot::words(
            surface,
            ShellRect {
                w: r.w - tag_w - scaled(&th, 8),
                ..r
            },
            x,
            cy,
            plot::note(&th, th.ink_faint),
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
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let plot_r = plot_rect(th, r, STAGES.len());
    for k in 0..STAGES.len() as i32 {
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
    id: "agent-timing",
    group: ShellPartGroupV1::Charts,
    name: "エージェントの時間",
    role: "一つの作業の段階（調べる、頼む、ビルド、比べる、確認待ち、入れ替え）を時刻の軸に並べ、誰が時間を使ったかで塗り分ける。作業中の段階は経った時間だけ伸びる",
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
    play_ms: kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

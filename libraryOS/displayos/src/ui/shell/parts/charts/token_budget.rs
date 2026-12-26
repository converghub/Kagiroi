//! token-budget（トークンの予算）: a night's budget of tokens, set by the
//! person, and what each piece of work used of it, stacked in one bar on
//! a scale of tokens, with what is left. Each piece of work has its fill
//! and its row with its amount. When Claude Code reports a new amount the
//! piece at work grows on a spring and the count rolls; it does not grow
//! between reports. Past eight tenths the count turns to the color of
//! attention; at the budget the work is stopped and the part says so.
//!
//! The values are given by Claude Code; the part draws them. The sample
//! is an example (62% of the budget, as in the morning of the demo).

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::button::{self, Words};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::plot::{self, Fill, Key, Reading, Scale};

/// One piece of work and what it used.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Use<'a> {
    pub name: &'a str,
    pub tokens: u32,
    /// Still at work: a ring turns after its part of the bar.
    pub working: bool,
}

const FILLS: [Fill; 4] = [Fill::Solid, Fill::Stripes, Fill::Dots, Fill::Outline];

fn color(th: &ShellThemeV1, k: usize) -> Rgb {
    [th.ink_soft, th.brand_low, th.brand_low, th.brand_low][k.min(3)]
}

/// The budget in `r`: `uses` against `budget` tokens; the piece at work
/// grown from `was` tokens `since` ago; `reading` says whether the amounts
/// came at all.
pub(in super::super) fn draw_budget(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    uses: &[Use<'_>],
    budget: u32,
    was: Option<u32>,
    since: Option<u64>,
    reading: Reading,
    chosen: Option<(usize, f32)>,
    line: (&str, Option<kit::Mark>),
    look: &PartLook,
) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + scaled(&th, 7);
    let used: u32 = uses.iter().map(|u| u.tokens).sum();
    let share = used as f32 / budget as f32;
    let of = format::text(format_args!(
        " / {}",
        plot::count(u64::from(budget)).as_str()
    ));
    let of_w = plot::words_right(
        surface,
        r,
        r.right(),
        cy,
        plot::digits(&th, 11, th.ink_faint),
        of.as_str(),
    );
    if reading.value().is_some() {
        let new = plot::count(u64::from(used));
        let old = was.map_or(ShellText::EMPTY, |w| {
            plot::count(u64::from(used - uses.last().map_or(0, |u| u.tokens) + w))
        });
        let cols = new.as_str().len().max(old.as_str().len());
        let color = if share >= 0.8 { th.attention } else { th.ink };
        kit::ticker(
            surface,
            r.right() - of_w,
            plot::top(&th, cy, 12),
            plot::digits(&th, 12, color),
            old.as_str(),
            new.as_str(),
            cols,
            since,
            TICKER_MS,
        );
    }
    let _ = plot::words(
        surface,
        ShellRect { w: r.w / 2, ..r },
        r.x,
        cy,
        th.text(12, th.ink_soft),
        title,
    );
    let bar = ShellRect {
        x: r.x,
        y: r.y + scaled(&th, 18),
        w: r.w,
        h: scaled(&th, 12),
    };
    let scale = Scale::new(0.0, budget as f32 / 1e6, 0.5);
    let x_of = |tokens: f32| scale.at(tokens / 1e6, bar.x as f32, bar.right() as f32);
    paint::fill_round_rect(surface, bar, scaled(&th, 3), th.line, plot::grid_alpha(&th));
    let mut at = 0.0f32;
    let n = uses.len();
    match reading {
        Reading::Value(_) => {
            for (k, u) in uses.iter().enumerate() {
                let tokens = if k + 1 == n {
                    plot::lerp(
                        was.unwrap_or(u.tokens) as f32,
                        u.tokens as f32,
                        plot::bar_t(since),
                    )
                } else {
                    u.tokens as f32
                };
                let x0 = libm::roundf(x_of(at)) as i32;
                let x1 = libm::roundf(x_of(at + tokens)).min(bar.right() as f32) as i32;
                at += tokens;
                let piece = ShellRect {
                    x: x0,
                    w: (x1 - x0 - 1).max(1),
                    ..bar
                };
                let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
                plot::fill(surface, piece, FILLS[k.min(3)], color(&th, k), dim);
                if let Some((_, l)) = chosen.filter(|(c, _)| *c == k) {
                    paint::stroke_round_rect(
                        surface,
                        kit::grown(piece, 2),
                        scaled(&th, 3),
                        look.live,
                        (230.0 * l) as u8,
                    );
                }
                if u.working {
                    let size = scaled(&th, 10) as f32;
                    plot::missing(
                        surface,
                        Reading::Pending,
                        (x1 as f32 + size / 2.0 + 3.0).min(bar.right() as f32 - size / 2.0),
                        (bar.y + bar.h / 2) as f32,
                        size,
                        look,
                        1.0,
                    );
                }
            }
        }
        other => {
            let size = scaled(&th, 10) as f32;
            plot::missing(
                surface,
                other,
                bar.x as f32 + size / 2.0 + 3.0,
                (bar.y + bar.h / 2) as f32,
                size,
                look,
                kit::mark_drawn(look),
            );
        }
    }
    // Eight tenths, and the scale.
    let warn_x = libm::roundf(x_of(budget as f32 * 0.8)) as i32;
    plot::vdash(
        surface,
        warn_x,
        bar.y - scaled(&th, 2),
        bar.bottom() + scaled(&th, 2),
        th.ink_soft,
        170,
        2,
        2,
    );
    for k in 0..scale.ticks() {
        let x =
            libm::roundf(scale.at(scale.tick(k), bar.x as f32, (bar.right() - 1) as f32)) as i32;
        plot::vrule(
            surface,
            x,
            bar.bottom() + 1,
            bar.bottom() + scaled(&th, 4),
            th.line,
            plot::grid_alpha(&th).saturating_mul(2),
        );
    }
    plot::x_axis(
        surface,
        r,
        ShellRect {
            y: bar.bottom(),
            h: 0,
            ..bar
        },
        &scale,
        bar.bottom() + scaled(&th, 11),
        "百万",
        false,
    );
    // Each piece of work, a row.
    let rh = scaled(&th, 14);
    for (k, u) in uses.iter().enumerate() {
        let ly = bar.bottom() + scaled(&th, 27) + rh * k as i32;
        let dim = chosen.map_or(1.0, |(c, l)| if c == k { 1.0 } else { 1.0 - 0.5 * l });
        let _ = plot::entry(
            surface,
            ShellRect {
                w: r.w - scaled(&th, 120),
                ..r
            },
            r.x,
            ly,
            Key::Area(FILLS[k.min(3)]),
            color(&th, k),
            u.name,
            ground,
            dim,
        );
        if reading.value().is_some() {
            let s = plot::count(u64::from(u.tokens));
            let _ = plot::words_right(
                surface,
                r,
                r.right() - scaled(&th, 44),
                ly,
                plot::digits(&th, 11, th.ink_soft),
                s.as_str(),
            );
            let pct = format::text(format_args!(
                "{}%",
                libm::roundf(u.tokens as f32 / budget as f32 * 100.0) as u32
            ));
            let _ = plot::words_right(
                surface,
                r,
                r.right(),
                ly,
                plot::digits(&th, 11, th.ink_faint),
                pct.as_str(),
            );
        } else {
            let _ = plot::words_right(surface, r, r.right(), ly, plot::note(&th, th.ink_dim), "—");
        }
    }
    let (words, mark) = line;
    let ny = r.bottom() - scaled(&th, 6);
    let mut x = r.x;
    if let Some(mark) = mark {
        let size = scaled(&th, 10) as f32;
        let c = if mark == kit::Mark::Check {
            th.ok
        } else {
            th.attention
        };
        kit::mark(
            surface,
            x as f32,
            ny as f32 - size / 2.0,
            size,
            mark,
            kit::mark_drawn(look),
            c,
        );
        x += size as i32 + scaled(&th, 5);
    }
    let warn = mark == Some(kit::Mark::Cross);
    let _ = plot::words(
        surface,
        ShellRect {
            w: r.w - plot::example_w(&th) - scaled(&th, 8),
            ..r
        },
        x,
        ny,
        plot::note(&th, if warn { th.attention } else { th.ink_faint }),
        words,
    );
}

// ---- the sample -------------------------------------------------------------------

const BUDGET: u32 = 2_000_000;

/// A night's work (an example).
const USES: [Use<'static>; 4] = [
    Use {
        name: "指標を測る",
        tokens: 180_000,
        working: false,
    },
    Use {
        name: "accept4 の空回りを直す",
        tokens: 520_000,
        working: false,
    },
    Use {
        name: "TLB の全消去を減らす",
        tokens: 460_000,
        working: false,
    },
    Use {
        name: "fork の複製を省く",
        tokens: 80_000,
        working: true,
    },
];

/// What the piece at work has used at each report of the sample.
const REPORTS: [u32; 7] = [80_000, 200_000, 320_000, 460_000, 600_000, 760_000, 840_000];

const REPORT: Words<'static> = Words {
    ready: "利用量の報告",
    working: "利用量の報告",
    done: "利用量の報告",
    failed: "利用量の報告",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 124))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 124) + scaled(th, 30))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w: button::width(th, &REPORT),
        h,
    }
}

fn left_line(used: u32) -> ShellText {
    if used >= BUDGET {
        format::plain("上限に届いたので、残りの作業を止めました")
    } else {
        format::text(format_args!(
            "残り {} トークン（上限は本人が決めた値）",
            plot::count(u64::from(BUDGET - used)).as_str()
        ))
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        let body = ShellRect {
            h: size(&th).1,
            ..r
        };
        let title = "1 晩の上限と使った量";
        let mut uses = USES;
        let mut was = None;
        let mut since = None;
        let mut chosen = None;
        let mut reading = Reading::Value(0.0);
        let used = |uses: &[Use<'_>]| uses.iter().map(|u| u.tokens).sum::<u32>();
        let mut line = left_line(used(&uses));
        let mut mark = None;
        if look.trying {
            let k = usize::from(look.value) % REPORTS.len();
            let fixed: u32 = USES[..3].iter().map(|u| u.tokens).sum();
            uses[3].tokens = REPORTS[k].min(BUDGET - fixed);
            if let Some(t) = plot::value_since(look) {
                was = Some(REPORTS[usize::from(look.was) % REPORTS.len()].min(BUDGET - fixed));
                since = Some(t);
            }
            let total = used(&uses);
            line = left_line(total);
            if total >= BUDGET {
                uses[3].working = false;
                mark = Some(kit::Mark::Cross);
            }
        } else {
            match look.state {
                ShellPartStateV1::Hover => {
                    chosen = Some((1, look.out(0, TOUCH_MS)));
                    line = format::text(format_args!(
                        "accept4 の空回りを直す　{} トークン（上限の 26%）",
                        plot::count(520_000).as_str()
                    ));
                }
                ShellPartStateV1::Running => {
                    line = format::plain("fork の複製を省いています。次の報告を待っています");
                }
                ShellPartStateV1::Done => {
                    uses[3].working = false;
                    uses[3].tokens = 200_000;
                    was = Some(80_000);
                    since = plot::since(look);
                    mark = Some(kit::Mark::Check);
                    line = format::text(format_args!(
                        "今夜の作業を終えた。残り {}",
                        plot::count(u64::from(BUDGET - used(&uses))).as_str()
                    ));
                }
                ShellPartStateV1::Failed => {
                    uses[3].working = false;
                    uses[3].tokens = BUDGET - used(&uses[..3]);
                    mark = Some(kit::Mark::Cross);
                    line = left_line(BUDGET);
                }
                ShellPartStateV1::Disabled => {
                    reading = Reading::Absent;
                    line = format::plain("Claude Code にログインしていません");
                }
                _ => {}
            }
        }
        draw_budget(
            surface,
            body,
            title,
            &uses,
            BUDGET,
            was,
            since,
            reading,
            chosen,
            (line.as_str(), mark),
            look,
        );
        plot::example_tag(
            surface,
            ShellRect {
                x: body.right() - plot::example_w(&th),
                y: body.bottom() - scaled(&th, 14),
                w: plot::example_w(&th),
                h: scaled(&th, 15),
            },
            look.ground,
        );
        if look.trying {
            let mut one = *look;
            one.state = ShellPartStateV1::Idle;
            button::draw_button(
                surface,
                button_rect(&th, r),
                &one,
                ButtonLevel::Quiet,
                &REPORT,
                0.0,
                0,
            );
        }
    });
}

const SETTLE_MS: u64 = BAR_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SETTLE_MS.max(TICKER_MS + 9 * 45).max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(SETTLE_MS.max(TICKER_MS + 9 * 45).max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(button_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued((tried.value + 1) % REPORTS.len() as u16, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "token-budget",
    group: ShellPartGroupV1::Charts,
    name: "トークンの予算",
    role: "1 晩の上限（本人が決めた値）に対して、作業ごとに使った分を積み上げ、残りを示す。報告が来るたびに伸び、上限に届くと作業を止めたことを書く",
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
    play_ms: SETTLE_MS + kit::MARK_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

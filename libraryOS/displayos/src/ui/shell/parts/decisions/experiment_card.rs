//! experiment-card（試しのカード）: one measured trial: what was tried,
//! under which conditions, and for each measure the baseline against the
//! candidate as two bars with their numbers. While it is measured a ring
//! turns and the bars stay empty; when the record comes the bars grow to
//! their values and the numbers roll to them. A trial that stopped says
//! where.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One measure: its name, its unit, the baseline's and the candidate's
/// values (as written), and the most the bars stand for.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Measure<'a> {
    pub name: &'a str,
    pub unit: &'a str,
    pub base: (&'a str, f32),
    pub candidate: (&'a str, f32),
    pub most: f32,
}

const MEASURES: [Measure<'static>; 2] = [
    Measure {
        name: "CPU",
        unit: "コア",
        base: ("0.90", 0.90),
        candidate: ("0.01", 0.01),
        most: 1.0,
    },
    Measure {
        name: "接続の遅れ",
        unit: "ms",
        base: ("0.42", 0.42),
        candidate: ("0.47", 0.47),
        most: 1.0,
    },
];
const TITLE: &str = "accept4 の待ち方を変える";
const WHERE: &str = "複製した VM · 同じ負荷 60 秒 · 3 回の中央値";
/// How long the sample's measuring takes.
const WORK_MS: u64 = 1_400;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 140))
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("計測中", th.brand_low, None),
        ShellPartStateV1::Done => t("差あり", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("止まった", th.attention, Some(kit::Mark::Cross)),
        _ => t("予定", th.ink_soft, None),
    }
}

fn button_rect(th: &ShellThemeV1, r: ShellRect, words: &str) -> ShellRect {
    let pad = scaled(th, 12);
    let w = widgets::button_width(th, words);
    let h = common::button_h(th);
    ShellRect {
        x: r.right() - pad - w,
        y: r.bottom() - pad - h + scaled(th, 4),
        w,
        h,
    }
}

fn words_of(state: ShellPartStateV1) -> &'static str {
    match state {
        ShellPartStateV1::Idle => "計測する",
        _ => "もう一度",
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    widgets::card(surface, r);
    let pad = scaled(&th, 12);
    let inner = kit::grown(r, -pad);
    let now = tag(&th, look.state);
    let ring = if look.state == ShellPartStateV1::Running {
        scaled(&th, 16)
    } else {
        0
    };
    let cy = common::head(surface, inner, TITLE, None, common::tag_w(&th, &now) + ring);
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, inner, cy, look, &now, before.as_ref());
    if ring > 0 {
        common::stand_mark(
            surface,
            (inner.right() - common::tag_w(&th, &now) - ring / 2 - 2) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    let wy = inner.y + scaled(&th, 22);
    let _ = common::text_fit(
        surface,
        inner.x,
        th.text_top(wy, 11),
        th.text(11, th.ink_faint),
        WHERE,
        inner.w,
    );
    // The measures: the baseline over the candidate, a bar and a number
    // each.
    let grown = match look.state {
        ShellPartStateV1::Done => look.out(0, SHOW_MS),
        _ => 0.0,
    };
    let rolling = (look.state == ShellPartStateV1::Done && look.moves()).then_some(look.since_ms);
    let label_w = scaled(&th, 64);
    let num_w = scaled(&th, 92);
    let bar_x = inner.x + label_w;
    let bar_w = inner.w - label_w - num_w;
    let digits = common::mono(&th, 11, th.ink);
    for (at, m) in MEASURES.iter().enumerate() {
        let y0 = inner.y + scaled(&th, 34) + at as i32 * scaled(&th, 31);
        let _ = common::text_fit(
            surface,
            inner.x,
            th.text_top(y0 + scaled(&th, 12), 12),
            th.text(12, th.ink_soft),
            m.name,
            label_w - scaled(&th, 6),
        );
        for (k, (who, (words, value), color)) in [
            ("3f2a77", m.base, th.ink_faint),
            ("9c41e0", m.candidate, look.live),
        ]
        .into_iter()
        .enumerate()
        {
            let by = y0 + scaled(&th, 4) + k as i32 * scaled(&th, 13);
            let bar = ShellRect {
                x: bar_x,
                y: by,
                w: bar_w,
                h: scaled(&th, 5),
            };
            let measured = look.state == ShellPartStateV1::Done;
            common::bar(
                surface,
                bar,
                if measured {
                    value / m.most * grown
                } else {
                    0.0
                },
                color,
                230,
            );
            // The number at the right, rolling in when it came.
            let ny = by + bar.h / 2;
            let right =
                inner.right() - paint::measure(m.unit, th.text(11, th.ink_faint)) - scaled(&th, 4);
            if measured {
                kit::ticker(
                    surface,
                    right,
                    th.text_top(ny, 11),
                    digits,
                    "0.00",
                    words,
                    words.len(),
                    rolling,
                    TICKER_MS,
                );
            } else {
                let _ = paint::text_right(
                    surface,
                    right,
                    th.text_top(ny, 11),
                    common::mono(&th, 11, th.ink_faint),
                    "—",
                    scaled(&th, 40),
                );
            }
            let _ = paint::text(
                surface,
                right + scaled(&th, 4),
                th.text_top(ny, 11),
                th.text(11, th.ink_faint),
                m.unit,
                scaled(&th, 30),
            );
            let _ = paint::text(
                surface,
                bar_x + bar_w + scaled(&th, 6),
                th.text_top(ny, 11),
                common::mono(&th, 11, th.ink_faint),
                who,
                scaled(&th, 46),
            );
        }
    }
    // What came of it.
    let ly = r.bottom() - pad - scaled(&th, 5);
    let says = match look.state {
        ShellPartStateV1::Done => "CPU は 0.90 → 0.01 コア。遅れは誤差の内",
        ShellPartStateV1::Failed => "2 回目で複製した VM が応答しなくなった",
        ShellPartStateV1::Running => "同じ負荷を 3 回かける",
        _ => "基準 3f2a77 と候補 9c41e0 を比べる",
    };
    let room = if look.trying && look.state != ShellPartStateV1::Running {
        button_rect(&th, r, words_of(look.state)).x - inner.x - scaled(&th, 8)
    } else {
        inner.w
    };
    let old = look.from.map(|from| match from {
        ShellPartStateV1::Running => "同じ負荷を 3 回かける",
        _ => "基準 3f2a77 と候補 9c41e0 を比べる",
    });
    common::swap_words(
        surface,
        ShellRect {
            x: inner.x,
            y: ly - scaled(&th, 9),
            w: room,
            h: scaled(&th, 18),
        },
        inner.x,
        th.text_top(ly, 12),
        old,
        says,
        th.text(
            12,
            if look.state == ShellPartStateV1::Failed {
                th.attention
            } else {
                th.ink
            },
        ),
        look.out(0, MOVE_MS),
        th.card,
    );
    if look.trying && look.state != ShellPartStateV1::Running {
        let words = words_of(look.state);
        let level = if look.state == ShellPartStateV1::Idle {
            ButtonLevel::Primary
        } else {
            ButtonLevel::Normal
        };
        common::button(surface, button_rect(&th, r, words), look, 0, words, level);
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => {
            look.within(SHOW_MS.max(kit::MARK_MS))
                || (look.moves() && kit::ticker_rolling(4, look.since_ms, TICKER_MS))
        }
        ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    common::ending_look(tried, now_ms, WORK_MS, false)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state != ShellPartStateV1::Running {
        out.push(button_rect(th, r, words_of(look.state)));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match look.state {
        ShellPartStateV1::Idle => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        ShellPartStateV1::Running => None,
        _ => Some(ShellPartsTryV1::start(tried.part, now_ms)),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "experiment-card",
    group: ShellPartGroupV1::Decisions,
    name: "試しのカード",
    role: "試したこと、条件、測ったものごとの基準と候補を二本の棒と数で示す。計測中は輪が回って棒は空のまま、記録が来ると棒が伸び数が回る。止まった試しは止まった所を言う",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: TICKER_MS + 4 * 45 + 100,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

//! decision-pipeline（判断の流れ）: the stages a decision goes through —
//! found, ways, compared, gates, decided, put in — as marks on one line:
//! passed with a check, at work with a ring, stopped with a cross, not
//! reached as a faint ring. Picking another decision's record turns the
//! marks to its stages one after another.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const STAGES: [&str; 6] = ["見つけた", "案", "比べた", "関門", "決めた", "入れた"];

/// The decisions' records: what, how many stages passed, how the next one
/// stands, and what it says.
const RECORDS: [(&str, usize, Stand, &str); 3] = [
    ("accept4 の空回り", 6, Stand::Ok, "6 段を通り、自動で入れた"),
    (
        "接続先を足す",
        4,
        Stand::Waits,
        "権限が広がるので、本人の確認を待っている",
    ),
    (
        "カーネルで待つ",
        3,
        Stand::Wrong,
        "関門で止めた: カーネルの変更は範囲の外",
    ),
];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 100))
}

fn xs(th: &ShellThemeV1, r: ShellRect) -> [i32; 6] {
    let _ = th;
    let step = r.w / 6;
    core::array::from_fn(|i| r.x + step * i as i32 + step / 2)
}

fn line_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th) + scaled(th, 10)
}

/// The record shown in `look`, how many stages it had passed, and the
/// stage it stands at.
fn record(look: &PartLook) -> (usize, usize, Stand) {
    if look.trying {
        let at = usize::from(look.value).min(2);
        return (at, RECORDS[at].1, RECORDS[at].2);
    }
    match look.state {
        ShellPartStateV1::Running => (0, 3, Stand::At),
        ShellPartStateV1::Done => (0, 6, Stand::Ok),
        ShellPartStateV1::Failed => (2, 3, Stand::Wrong),
        _ => (0, 0, Stand::Ahead),
    }
}

fn stand_of(passed: usize, next: Stand, stage: usize) -> Stand {
    if stage < passed {
        Stand::Ok
    } else if stage == passed {
        next
    } else {
        Stand::Ahead
    }
}

fn chip_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let gap = scaled(th, 6);
    let mut x = r.x;
    core::array::from_fn(|at| {
        let w = widgets::button_width(th, RECORDS[at].0);
        let rect = ShellRect {
            x,
            y: r.bottom() - common::button_h(th),
            w,
            h: common::button_h(th),
        };
        x += w + gap;
        rect
    })
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let (at, passed, next) = record(look);
    let _ = common::head(surface, r, RECORDS[at].0, Some("判断が通った段"), 0);
    let x = xs(&th, r);
    let y = line_y(&th, r) as f32;
    let (lc, la) = common::rest_line(&th);
    paint::line(surface, (x[0] as f32, y), (x[5] as f32, y), 1.2, lc, la);
    // The stages turn to the record one after another: on a change of the
    // record in the sample, or as the state comes.
    let since = if look.trying {
        if look.clock_ms == 0 {
            REST
        } else {
            look.value_since_ms
        }
    } else if look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    let was = common::was(look).map(|w| {
        let w = usize::from(w).min(2);
        (RECORDS[w].1, RECORDS[w].2)
    });
    let filled_to = |stage: usize| -> f32 {
        let s = stand_of(passed, next, stage);
        if s == Stand::Ok { 1.0 } else { 0.0 }
    };
    // The line through the stages passed.
    for stage in 0..5 {
        let t = if since == REST {
            1.0
        } else {
            super::super::super::motion::ease_out(super::super::motion::stagger::stagger(
                since,
                stage,
                STAGGER_MS * 2,
                MOVE_MS,
            ))
        };
        if filled_to(stage) >= 1.0 && stand_of(passed, next, stage + 1) != Stand::Ahead {
            let to = x[stage + 1] as f32;
            common::line_part(
                surface,
                (x[stage] as f32, y),
                (to, y),
                t,
                2.2,
                look.live,
                220,
            );
        }
    }
    let size = scaled(&th, 12) as f32;
    for (stage, name) in STAGES.iter().enumerate() {
        let now = stand_of(passed, next, stage);
        let t = if since == REST {
            1.0
        } else {
            super::super::super::motion::ease_out(super::super::motion::stagger::stagger(
                since,
                stage,
                STAGGER_MS * 2,
                MOVE_MS,
            ))
        };
        let shown = match was {
            Some((wp, wn)) if t < 0.5 => stand_of(wp, wn, stage),
            _ => now,
        };
        let cx = x[stage] as f32;
        paint::fill_circle(surface, cx, y, size * 0.75, look.ground, 255);
        common::stand_mark(
            surface,
            cx,
            y,
            size,
            shown,
            look,
            if since == REST {
                1.0
            } else {
                (t * 2.0 - 1.0).clamp(0.0, 1.0)
            },
        );
        let ink = match shown {
            Stand::Ahead => th.ink_faint,
            Stand::Wrong => th.attention,
            _ => th.ink_soft,
        };
        let _ = common::text_mid(
            surface,
            x[stage] - r.w / 12,
            th.text_top(y as i32 + scaled(&th, 16), 11),
            th.text(11, ink),
            name,
            r.w / 6,
        );
    }
    if look.trying {
        for (k, c) in chip_rects(&th, r).iter().enumerate() {
            let on = usize::from(look.value) == k;
            common::button(
                surface,
                *c,
                look,
                k as u8,
                RECORDS[k].0,
                if on {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
            );
        }
    } else {
        let says = match look.state {
            ShellPartStateV1::Running => "関門を通している。複製した VM で比べている",
            ShellPartStateV1::Idle => "記録が来た段から印が付く",
            _ => RECORDS[at].3,
        };
        common::foot(
            surface,
            r,
            r.x,
            r.right(),
            None,
            says,
            th.text(11, th.ink_soft),
            1.0,
            look.ground,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    let total = STAGGER_MS * 2 * 5 + MOVE_MS + kit::MARK_MS;
    if look.trying {
        return look.value_within(total);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(total),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for c in chip_rects(th, r) {
        out.push(c);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control);
    if tried.value == value {
        return None;
    }
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-pipeline",
    group: ShellPartGroupV1::Decisions,
    name: "判断の流れ",
    role: "判断が見つけた・案・比べた・関門・決めた・入れたのどの段を通ったかを一本の線の印で示す。通った段はチェック、作業中は輪、止まった段はバツの印。別の判断の記録を選ぶと、段が順に替わる",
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
    play_ms: STAGGER_MS * 2 * 5 + MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

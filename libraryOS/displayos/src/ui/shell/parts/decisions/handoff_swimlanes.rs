//! handoff-swimlanes（引き継ぎのレーン）: who did what in turn, one lane a
//! party — the person, Claude Code in the guest, Claude on the host and
//! Kagiroi — with what each did placed along time and a line from each
//! piece of work to the one it was handed to. A handoff in flight draws
//! its line and turns a ring at the one it went to; picking a step says
//! what was handed over and how.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand, Who};

const LANES: [Who; 4] = [Who::Guest, Who::Host, Who::System, Who::Me];
/// The steps in order: the lane, what it shows and what was handed on.
const STEPS: [(usize, &str, &str); 5] = [
    (
        0,
        "見つけた",
        "ゲスト: displayos の accept4 が毎秒 約 5,000 回",
    ),
    (
        1,
        "比べる",
        "ゲスト → ホスト: 複製した VM で比べてほしい（mcpfs）",
    ),
    (
        0,
        "差分",
        "ホスト → ゲスト: CPU 0.9 → 0.01 コア。差分を作る",
    ),
    (
        2,
        "試用",
        "ゲスト → Kagiroi: 決めた範囲の中。自動で入れ替える",
    ),
    (3, "評価", "Kagiroi → 本人: 入れた。役に立ったかを付ける"),
];

fn lane_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + lane_h(th) * LANES.len() as i32 + common::foot_h(th) + scaled(th, 6),
    )
}

fn label_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 58)
}

fn item(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let x0 = r.x + label_w(th);
    let col = (r.right() - x0) / STEPS.len() as i32;
    let w = col - scaled(th, 14);
    let lane = STEPS[at].0 as i32;
    ShellRect {
        x: x0 + col * at as i32 + scaled(th, 2),
        y: r.y + common::head_h(th) + lane * lane_h(th) + scaled(th, 2),
        w,
        h: lane_h(th) - scaled(th, 4),
    }
}

/// How many steps are done in `look`, the step handed to now (if one is in
/// flight) and how far its line is drawn.
fn progress(look: &PartLook) -> (usize, Option<usize>, f32) {
    if look.trying {
        let n = usize::from(look.value).min(STEPS.len() - 1);
        return (n + 1, (n > 0).then_some(n), look.value_out(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Running => (4, Some(3), look.out(0, SHOW_MS)),
        ShellPartStateV1::Done => (5, Some(4), look.out(0, SHOW_MS)),
        _ => (STEPS.len(), None, 1.0),
    }
}

fn step_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    let words = if usize::from(look.value) + 1 >= STEPS.len() {
        "初めから"
    } else {
        "次の受け渡し"
    };
    common::button_at(th, r.right(), r.bottom() - common::button_h(th), words)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let _ = common::head(
        surface,
        r,
        "accept4 の空回りを直すまで",
        Some("左から順に"),
        0,
    );
    let lh = lane_h(&th);
    let top = r.y + common::head_h(&th);
    let (lc, la) = common::rest_line(&th);
    // The lanes: a name and a faint line between them.
    for (k, who) in LANES.iter().enumerate() {
        let y = top + k as i32 * lh;
        common::dot(
            surface,
            (r.x + scaled(&th, 4)) as f32,
            (y + lh / 2) as f32,
            scaled(&th, 3) as f32,
            who.color(&th),
            1.0,
        );
        let short = match who {
            Who::Guest => "ゲスト",
            Who::Host => "ホスト",
            other => other.short(),
        };
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 11),
            th.text_top(y + lh / 2, 11),
            th.text(11, th.ink_soft),
            short,
            label_w(&th) - scaled(&th, 12),
        );
        if k > 0 {
            super::super::super::paint::line(
                surface,
                (r.x as f32, y as f32 + 0.5),
                (r.right() as f32, y as f32 + 0.5),
                1.0,
                lc,
                la / 2,
            );
        }
    }
    let (done, flying, t) = progress(look);
    // The handoffs: from each step to the next, across the lanes.
    for at in 1..STEPS.len() {
        if at >= done {
            break;
        }
        let a = common::side(item(&th, r, at - 1), true);
        let b = common::side(item(&th, r, at), false);
        let (color, alpha, part) = if flying == Some(at) {
            (look.live, 230, t)
        } else {
            (lc, la.saturating_mul(2), 1.0)
        };
        common::elbow(
            surface,
            a,
            b,
            part,
            if flying == Some(at) { 2.0 } else { 1.2 },
            color,
            alpha,
        );
        if part >= 1.0 {
            common::arrow_head(surface, b, (1.0, 0.0), scaled(&th, 4) as f32, color, alpha);
        }
    }
    for (at, (lane, words, _)) in STEPS.iter().enumerate() {
        let rect = item(&th, r, at);
        let shown = at < done;
        let edge = if flying == Some(at) && shown {
            (look.live, 200)
        } else if shown {
            (LANES[*lane].color(&th), 150)
        } else {
            common::rest_line(&th)
        };
        let ink = if shown { th.ink } else { th.ink_faint };
        common::node(surface, rect, words, ink, edge, 0);
        // The one handed to while it works, and the end of the last.
        let mark = if !look.trying && look.state == ShellPartStateV1::Running && at == 3 {
            Some(Stand::At)
        } else if !look.trying && look.state == ShellPartStateV1::Done && at == 4 {
            Some(Stand::Ok)
        } else {
            None
        };
        if let Some(stand) = mark {
            let size = scaled(&th, 9) as f32;
            super::super::super::paint::fill_circle(
                surface,
                rect.right() as f32,
                rect.y as f32,
                size * 0.7,
                look.ground,
                255,
            );
            common::stand_mark(
                surface,
                rect.right() as f32,
                rect.y as f32,
                size,
                stand,
                look,
                kit::mark_drawn(look),
            );
        }
    }
    let line = |n: usize| -> &'static str { STEPS[n.min(STEPS.len() - 1)].2 };
    let (new, old) = if look.trying {
        (
            line(usize::from(look.value)),
            common::was(look).map(|w| line(usize::from(w))),
        )
    } else {
        match look.state {
            ShellPartStateV1::Running => (line(3), None),
            ShellPartStateV1::Done => (line(4), None),
            _ => ("4 回の受け渡しで直した（12-08 の見本）", None),
        }
    };
    let right = if look.trying {
        step_rect(&th, r, look).x - scaled(&th, 8)
    } else {
        r.right()
    };
    common::foot(
        surface,
        r,
        r.x,
        right,
        old,
        new,
        th.text(11, th.ink_soft),
        common::value_t(look),
        look.ground,
    );
    if look.trying {
        let words = if usize::from(look.value) + 1 >= STEPS.len() {
            "初めから"
        } else {
            "次の受け渡し"
        };
        common::button(
            surface,
            step_rect(&th, r, look),
            look,
            0,
            words,
            ButtonLevel::Normal,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(kit::MARK_MS).max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(step_rect(th, r, look));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let next = if usize::from(tried.value) + 1 >= STEPS.len() {
        0
    } else {
        tried.value + 1
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "handoff-swimlanes",
    group: ShellPartGroupV1::Decisions,
    name: "引き継ぎのレーン",
    role: "ゲストの Claude、ホストの Claude、Kagiroi、本人のレーンに、したことを時の順に置き、渡した先へ線で結ぶ。渡している最中は線が引かれ、受けた側の輪が回る。選ぶと何を渡したかが出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

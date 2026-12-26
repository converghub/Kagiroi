//! decision-tree（判断の木）: a decision that branches on conditions, as
//! a staircase of questions with a yes going on to the right and a no going
//! down to an answer. A change taken through it lights its way, drawn
//! question by question; the answer it lands on carries a mark. The sample
//! is the range of swaps that go ahead without asking
//! (`kagiroi_pkg_format::policy`), shortened to three of its six questions.

use super::super::super::layout::ShellRect;
use super::super::super::motion::SHOW_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The questions, in order: a yes goes on to the next, a no to its answer.
const QUESTIONS: [(&str, &str); 3] = [
    ("カーネル外？", "本人が確認"),
    ("権限は同じ？", "本人が確認"),
    ("関門に合格？", "入れない"),
];
/// Where every yes ends.
const YES: &str = "自動で入れる";

/// The changes taken through it: what they are and how many questions
/// they answer yes before the no (3: all of them).
const CHANGES: [(&str, usize); 3] = [
    ("pkgd 0.2.0", 3),
    ("接続先を足す", 1),
    ("カーネルで待つ", 0),
];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 376), scaled(th, 112))
}

/// The nodes: the questions along the top, each one's answer under the
/// next column, and the yes at the end of the top row.
fn places(th: &ShellThemeV1, r: ShellRect) -> ([ShellRect; 3], [ShellRect; 3], ShellRect) {
    let w = scaled(th, 82);
    let gap = (r.w - w * 4) / 3;
    let h = scaled(th, 22);
    let y0 = r.y + common::head_h(th) + scaled(th, 4);
    let y1 = y0 + h + scaled(th, 12);
    let at = |col: i32, y: i32| ShellRect {
        x: r.x + (w + gap) * col,
        y,
        w,
        h,
    };
    (
        core::array::from_fn(|i| at(i as i32, y0)),
        core::array::from_fn(|i| at(i as i32 + 1, y1)),
        at(3, y0),
    )
}

/// The change taken through in `look` and how far its way is drawn (in
/// questions passed, 0.0 to 3.0 or more), and whether it rests.
fn way(look: &PartLook) -> Option<(usize, f32)> {
    let per = SHOW_MS as f32;
    if look.trying {
        if look.value == 0 {
            return None;
        }
        let change = usize::from(look.value - 1).min(2);
        let t = if look.value_since_ms == super::super::REST || look.clock_ms == 0 {
            9.0
        } else {
            look.value_since_ms as f32 / per
        };
        return Some((change, t));
    }
    let drawn = |look: &PartLook| {
        if look.at_rest_now() {
            9.0
        } else {
            look.since_ms as f32 / per
        }
    };
    match look.state {
        ShellPartStateV1::Running => Some((0, drawn(look).min(2.0))),
        ShellPartStateV1::Done => Some((0, 2.0 + drawn(look))),
        ShellPartStateV1::Failed => Some((1, drawn(look))),
        _ => None,
    }
}

fn chip_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let gap = scaled(th, 6);
    let mut x = r.x;
    core::array::from_fn(|at| {
        let w = widgets::button_width(th, CHANGES[at].0);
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
    let disabled = look.state == ShellPartStateV1::Disabled;
    let _ = common::head(
        surface,
        r,
        "自動で進めてよいか",
        Some("右へ: はい · 下へ: いいえ"),
        0,
    );
    let (qs, nos, yes) = places(&th, r);
    let (lc, la) = common::rest_line(&th);
    let taken = way(look);
    let lit = |color: Rgb| if disabled { th.ink_faint } else { color };
    // The lines, at rest; then the way of the change over them.
    for i in 0..3 {
        let a = common::side(qs[i], true);
        let next = if i < 2 { qs[i + 1] } else { yes };
        let b = common::side(next, false);
        paint::line(surface, a, b, 1.2, lc, la);
        // A no goes down from under the question, then across.
        let down = (qs[i].x as f32 + qs[i].w as f32 * 0.5, qs[i].bottom() as f32);
        let to = common::side(nos[i], false);
        common::path(surface, &[down, (down.0, to.1), to], 1.0, 1.2, lc, la);
    }
    let mut end: Option<(ShellRect, bool)> = None;
    if let Some((change, t)) = taken {
        let yeses = CHANGES[change].1;
        let color = lit(look.live);
        for i in 0..=yeses.min(2) {
            let step = (t - i as f32).clamp(0.0, 1.0);
            if step <= 0.0 {
                break;
            }
            if i < yeses {
                let a = common::side(qs[i], true);
                let b = common::side(if i < 2 { qs[i + 1] } else { yes }, false);
                common::line_part(surface, a, b, step, 2.4, color, 230);
                if i == 2 && step >= 1.0 {
                    end = Some((yes, true));
                }
            } else {
                let down = (qs[i].x as f32 + qs[i].w as f32 * 0.5, qs[i].bottom() as f32);
                let to = common::side(nos[i], false);
                common::path(surface, &[down, (down.0, to.1), to], step, 2.4, color, 230);
                if step >= 1.0 {
                    end = Some((nos[i], false));
                }
            }
        }
    }
    // The nodes: the questions passed are outlined in the way's color.
    let passed = |i: usize| taken.is_some_and(|(c, t)| t >= i as f32 && i <= CHANGES[c].1);
    for (i, (q, no)) in QUESTIONS.iter().enumerate() {
        let edge = if passed(i) {
            (lit(look.live), 200)
        } else {
            common::rest_line(&th)
        };
        common::node(
            surface,
            qs[i],
            q,
            if disabled { th.ink_soft } else { th.ink },
            edge,
            0,
        );
        let landed = end.is_some_and(|(n, _)| n == nos[i]);
        let edge = if landed {
            (th.attention, 200)
        } else {
            common::rest_line(&th)
        };
        common::node(surface, nos[i], no, th.ink_soft, edge, 0);
    }
    let landed_yes = end.is_some_and(|(_, y)| y);
    common::node(
        surface,
        yes,
        YES,
        th.ink,
        if landed_yes {
            (th.ok, 200)
        } else {
            common::rest_line(&th)
        },
        if landed_yes { 20 } else { 0 },
    );
    // The mark of where it landed, or the ring of the question it is at.
    let size = scaled(&th, 10) as f32;
    if let Some((node, ok)) = end {
        paint::fill_circle(
            surface,
            node.right() as f32,
            node.y as f32,
            size * 0.7,
            look.ground,
            255,
        );
        common::stand_mark(
            surface,
            node.right() as f32,
            node.y as f32,
            size,
            if ok { Stand::Ok } else { Stand::Wrong },
            look,
            1.0,
        );
    } else if look.state == ShellPartStateV1::Running && !look.trying {
        let q = qs[2];
        paint::fill_circle(
            surface,
            q.right() as f32,
            q.y as f32,
            size * 0.7,
            look.ground,
            255,
        );
        common::stand_mark(
            surface,
            q.right() as f32,
            q.y as f32,
            size,
            Stand::At,
            look,
            1.0,
        );
    }
    // The changes to take through it, or what the one taken came to.
    if look.trying {
        for (at, c) in chip_rects(&th, r).iter().enumerate() {
            let on = look.value == at as u16 + 1;
            common::button(
                surface,
                *c,
                look,
                at as u8,
                CHANGES[at].0,
                if on {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
            );
        }
    } else {
        let says = match look.state {
            ShellPartStateV1::Running => "pkgd 0.2.0: 関門の記録を待っている",
            ShellPartStateV1::Done => "pkgd 0.2.0: 3 つとも満たした。自動で入れる",
            ShellPartStateV1::Failed => "接続先を足す: 権限が広がる。本人が確認する",
            ShellPartStateV1::Disabled => "自動で進めるのを止めている。毎回確認する",
            _ => "判定はパッケージのサービスと入れ替えの監督が行う",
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
    if look.trying {
        return look.value_within(SHOW_MS * 4);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(SHOW_MS * 3),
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
    let value = u16::from(control) + 1;
    if tried.value == value {
        return None;
    }
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-tree",
    group: ShellPartGroupV1::Decisions,
    name: "判断の木",
    role: "条件で枝分かれする判断を、はいで右へ、いいえで下の答えへ進む階段で示す。変更を通すと道が問いごとに引かれ、行き着いた答えに印が付く。見本は自動で進めてよい範囲の判定",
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
    play_ms: SHOW_MS * 3,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

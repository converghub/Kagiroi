//! agent-org-chart（頼む先の図）: who asks whom on Kagiroi, top down — the
//! person asks Claude Code in the guest and the lead on the host; Claude
//! Code asks Claude on the host to build and the package service to put a
//! version in; the package service hands the swap to the supervisor. The
//! lines are drawn in, level after level, as the chart shows. The way the
//! request of the record took is drawn strong: in the light while it is
//! answered (a ring turns at the one answering), and with a mark at the end
//! when it went in or was taken back.

use super::super::super::layout::ShellRect;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Node, Side, Stroke, Work};

/// A place in the chart: who, its label, its level and where across (in
/// twelfths of the width, its middle), whom it reports to, and what it is
/// asked.
struct Seat {
    who: Actor,
    label: &'static str,
    level: usize,
    across: i32,
    parent: Option<usize>,
    asked: &'static str,
}

const SEATS: [Seat; 7] = [
    Seat {
        who: Actor::Me,
        label: "本人",
        level: 0,
        across: 6,
        parent: None,
        asked: "本人 · 頼む先: ゲストの Claude、まとめ役",
    },
    Seat {
        who: Actor::Guest,
        label: "ゲスト Claude",
        level: 1,
        across: 4,
        parent: Some(0),
        asked: "ゲストの Claude · 頼む先: ホスト側の Claude、pkgd",
    },
    Seat {
        who: Actor::Lead,
        label: "まとめ役",
        level: 1,
        across: 10,
        parent: Some(0),
        asked: "まとめ役（ホスト） · 頼む先: 担当 8 本（parts-graphs ほか）",
    },
    Seat {
        who: Actor::Host,
        label: "ホスト Claude",
        level: 2,
        across: 2,
        parent: Some(1),
        asked: "ホスト側の Claude · 頼まれること: ビルドと検査（MCP 経由）",
    },
    Seat {
        who: Actor::Pkgd,
        label: "pkgd",
        level: 2,
        across: 6,
        parent: Some(1),
        asked: "パッケージのサービス · 照合と範囲の判定のあと、監督に渡す",
    },
    Seat {
        who: Actor::Lane,
        label: "担当 8 本",
        level: 2,
        across: 10,
        parent: Some(2),
        asked: "ホスト側の担当 · レーンごとに 1 本。部品・pkg・live-swap ほか",
    },
    Seat {
        who: Actor::Swapd,
        label: "swapd",
        level: 3,
        across: 6,
        parent: Some(4),
        asked: "入れ替えの監督 · 動かしたまま替え、20 秒正常を待つ",
    },
];

/// The seats the request of the record went through in `state`, and how
/// the last one stands.
fn way(state: ShellPartStateV1) -> (&'static [usize], Work) {
    match state {
        ShellPartStateV1::Running => (&[0, 1, 3], Work::Running),
        ShellPartStateV1::Done => (&[0, 1, 4, 6], Work::Done),
        ShellPartStateV1::Failed => (&[0, 1, 4, 6], Work::Failed),
        _ => (&[], Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn seat_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let seat = &SEATS[at];
    let w = scaled(th, 78);
    let h = scaled(th, 20);
    let levels = 4;
    let step = (f.body.h - h) / (levels - 1);
    let cx = f.body.x + f.body.w * seat.across / 12;
    let x = (cx - w / 2).clamp(f.body.x, f.body.right() - w);
    ShellRect {
        x,
        y: f.body.y + seat.level as i32 * step,
        w,
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "頼む先の図", "線は頼む向き");
    let (chosen, chose_t) = diagram::chosen(look);
    let (way, end) = way(look.state);
    let on_way = |a: usize, b: usize| way.windows(2).any(|w| w[0] == a && w[1] == b);
    let way_color = diagram::work_color(&th, end, look.live);
    // The lines, each from its parent's bottom to its top, level by level.
    for (at, seat) in SEATS.iter().enumerate() {
        let Some(parent) = seat.parent else {
            continue;
        };
        let (p, c) = (seat_rect(&th, r, parent), seat_rect(&th, r, at));
        let a = diagram::port(p, Side::Bottom);
        let b = diagram::port(c, Side::Top);
        let mid = (a.1 + b.1) / 2.0;
        let points = [a, (a.0, mid), (b.0, mid), b];
        let near = chosen.is_some_and(|c| c == at || c == parent);
        let stroke = if on_way(parent, at) {
            Stroke::strong(way_color)
        } else if near {
            Stroke::strong(look.live).faded(0.5 + 0.5 * chose_t)
        } else {
            let fade = if chosen.is_some() {
                1.0 - 0.5 * chose_t
            } else {
                1.0
            };
            Stroke::quiet(&th).faded(fade)
        };
        diagram::path(surface, &points, stroke, diagram::drawn(look, seat.level));
    }
    // The seats.
    for (at, seat) in SEATS.iter().enumerate() {
        let rect = seat_rect(&th, r, at);
        let (dy, strength) = diagram::appear(&th, look, seat.level);
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let on_the_way = way.contains(&at);
        let mut node = Node::of(&th, seat.who, seat.label);
        node.strength = strength
            * if chosen.is_some() && !on {
                1.0 - 0.35 * chose_t
            } else {
                1.0
            };
        node.ink = if on || on_the_way {
            th.ink
        } else {
            th.ink_soft
        };
        if on {
            node.edge = look.live;
            node.edge_alpha = 230;
            node.strong = true;
        } else if on_the_way {
            node.edge = way_color;
            node.edge_alpha = 200;
        }
        node.wash = diagram::wash(lit, held);
        if node.wash > 0 && !on {
            node.edge_alpha = node.edge_alpha.saturating_add(60);
        }
        let rect = ShellRect {
            y: rect.y + dy,
            ..rect
        };
        diagram::node(surface, rect, &node, look.ground);
        if way.last() == Some(&at) && end != Work::Waiting {
            let size = scaled(&th, 10) as f32;
            diagram::work_mark(
                surface,
                rect.right() as f32 - size / 2.0 - scaled(&th, 3) as f32,
                (rect.y + rect.h / 2) as f32,
                size,
                end,
                look,
                th.card,
            );
        }
    }
    let said = |at: Option<usize>| match at {
        Some(at) => SEATS[at].asked,
        None => match look.state {
            ShellPartStateV1::Running => "本人 → ゲスト → ホスト側の Claude: ビルドを待っています",
            ShellPartStateV1::Done => "本人 → ゲスト → pkgd → 監督: displayos を入れました",
            ShellPartStateV1::Failed => "監督が 20 秒正常を待てず、前の版に戻しました",
            _ => "頼む先は上から下へ。選ぶと、その頼む先が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if look.state == ShellPartStateV1::Failed && chosen.is_none() {
            th.attention
        } else {
            th.ink_soft
        },
    );
    let old = (look.trying && look.value != look.was).then(|| said(diagram::was_chosen(look)));
    diagram::foot(
        surface,
        f.foot,
        old,
        said(chosen),
        style,
        chose_t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    let works = way(look.state).1 == Work::Running;
    diagram::moving(look, diagram::drawn_ms(3).max(diagram::appear_ms(4)), works)
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..SEATS.len() {
        out.push(seat_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, SEATS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-org-chart",
    group: ShellPartGroupV1::Graphs,
    name: "頼む先の図",
    role: "本人からゲストの Claude とまとめ役へ、その先のホスト側の Claude、pkgd、監督、担当へと、誰が誰に頼むかを上から下へ描く。記録の頼みが通った道を太く示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! agent-graph（つながりの図）: who works (Claude Code in the guest, Claude
//! on the host, the supervisor, the package service), the ways they work
//! through (mcpfs, counting system calls, KLog2, `pkg add`, the swap, the
//! comparison) and what those reach (the running displayos, the cloned VM,
//! the store, the generations), in three columns named at their tops.
//! Lines join only neighboring columns. The way of the record's work is
//! drawn strong; picking a node lights its lines, quiets the rest and says
//! what it is.

use super::super::super::layout::ShellRect;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Node, Side, Stroke, Work};

/// A node: its label, whose it is (an agent's), its column and row, the
/// rows its column has, and what it is.
type Item = (&'static str, Option<Actor>, i32, i32, i32, &'static str);

const ITEMS: [Item; 14] = [
    (
        "ゲスト",
        Some(Actor::Guest),
        0,
        0,
        4,
        "ゲストの Claude · ゲストの中で調べ、頼む",
    ),
    (
        "ホスト",
        Some(Actor::Host),
        0,
        1,
        4,
        "ホスト側の Claude · ビルドと検査、複製した VM での比較",
    ),
    (
        "swapd",
        Some(Actor::Swapd),
        0,
        2,
        4,
        "入れ替えの監督 0.2.0 · 動かしたまま替える",
    ),
    (
        "pkgd",
        Some(Actor::Pkgd),
        0,
        3,
        4,
        "パッケージのサービス · 照合と範囲の判定",
    ),
    (
        "mcpfs",
        None,
        1,
        0,
        6,
        "mcpfs · ゲストとホストを結ぶ MCP の口。頼みと束が通る",
    ),
    (
        "回数を数える",
        None,
        1,
        1,
        6,
        "回数を数える · 直近 10 秒のシステムコール（DiagnosticsOS）",
    ),
    ("KLog2", None, 1, 2, 6, "KLog2 · displayos の記録を読む"),
    (
        "比べる",
        None,
        1,
        3,
        6,
        "比べる · 基準と候補を複製した VM で交互に動かす",
    ),
    (
        "pkg add",
        None,
        1,
        4,
        6,
        "pkg add · 束を置き場に入れ、世代を作る",
    ),
    (
        "入れ替え",
        None,
        1,
        5,
        6,
        "入れ替え · 境目で替え、20 秒正常を待つ",
    ),
    (
        "displayos",
        None,
        2,
        0,
        4,
        "displayos · 動いている画面のサービス",
    ),
    (
        "複製した VM",
        None,
        2,
        1,
        4,
        "複製した VM · 使っている Kagiroi には触れない",
    ),
    ("置き場", None, 2, 2, 4, "置き場 · 内容のハッシュで束を持つ"),
    (
        "世代",
        None,
        2,
        3,
        4,
        "世代 · 入っているものの組。前の世代に戻せる",
    ),
];

/// The lines, between neighboring columns.
const LINKS: [(usize, usize); 14] = [
    (0, 4),
    (1, 4),
    (0, 5),
    (0, 6),
    (1, 7),
    (0, 8),
    (3, 8),
    (2, 9),
    (5, 10),
    (6, 10),
    (7, 11),
    (8, 12),
    (8, 13),
    (9, 10),
];

/// The links of the record's work in `state`, and how it stands at the
/// last node.
fn work(state: ShellPartStateV1) -> (&'static [usize], usize, Work) {
    match state {
        ShellPartStateV1::Running => (&[2, 8], 5, Work::Running),
        ShellPartStateV1::Done => (&[7, 13], 10, Work::Done),
        ShellPartStateV1::Failed => (&[7, 13], 10, Work::Failed),
        _ => (&[], 0, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn caption_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 14)
}

fn item_rect(th: &ShellThemeV1, r: ShellRect, item: &Item) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = scaled(th, 68);
    let gap = (f.body.w - w * 3) / 2;
    let top = f.body.y + caption_h(th);
    let h = scaled(th, 15);
    let room = f.body.bottom() - top;
    let step = (room - h) / (item.4 - 1).max(1);
    ShellRect {
        x: f.body.x + (w + gap) * item.2,
        y: top + step * item.3,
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
    diagram::head(surface, f.head, "つながりの図", "者 · 道具 · 資源");
    let (chosen, chose_t) = diagram::chosen(look);
    let (links, last, end) = work(look.state);
    let color = diagram::work_color(&th, end, look.live);
    // The columns' names.
    for (col, name) in ["者", "道具", "資源"].iter().enumerate() {
        let rect = item_rect(&th, r, &(*name, None, col as i32, 0, 4, ""));
        diagram::fit_center(
            surface,
            rect.x + rect.w / 2,
            th.text_top(f.body.y + caption_h(&th) / 2 - scaled(&th, 2), 11),
            diagram::note(&th, th.ink_dim),
            name,
            rect.w,
        );
    }
    // The lines.
    for (k, (a, b)) in LINKS.iter().enumerate() {
        let (ra, rb) = (item_rect(&th, r, &ITEMS[*a]), item_rect(&th, r, &ITEMS[*b]));
        let points = [
            diagram::port(ra, Side::Right),
            diagram::port(rb, Side::Left),
        ];
        let on_work = links.contains(&k);
        let touches = chosen.is_some_and(|c| c == *a || c == *b);
        let stroke = if on_work {
            let s = Stroke::strong(color);
            if end == Work::Failed { s.dashed() } else { s }
        } else if touches {
            Stroke::strong(look.live).faded(0.4 + 0.6 * chose_t)
        } else if chosen.is_some() {
            Stroke::quiet(&th).faded(1.0 - 0.6 * chose_t)
        } else {
            Stroke::quiet(&th)
        };
        diagram::path(
            surface,
            &points,
            stroke.bare(),
            diagram::drawn(look, ITEMS[*a].2 as usize * 2),
        );
    }
    // The nodes.
    for (k, item) in ITEMS.iter().enumerate() {
        let rect = item_rect(&th, r, item);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let linked = chosen.is_some_and(|c| {
            LINKS
                .iter()
                .any(|(a, b)| (*a == c && *b == k) || (*b == c && *a == k))
        });
        let on_work = links.iter().any(|l| LINKS[*l].0 == k || LINKS[*l].1 == k);
        let (_, strength) = diagram::appear(&th, look, item.2 as usize * 2);
        let mut node = match item.1 {
            Some(who) => Node::of(&th, who, item.0),
            None => Node::plain(&th, item.0),
        };
        node.strength = strength
            * if chosen.is_some() && !on && !linked {
                1.0 - 0.45 * chose_t
            } else {
                1.0
            };
        node.ink = if on || on_work { th.ink } else { th.ink_soft };
        if on {
            node.edge = look.live;
            node.edge_alpha = 235;
            node.strong = true;
        } else if on_work {
            node.edge = color;
            node.edge_alpha = 200;
        }
        // The resources' outline is square at its left: a thing, not a way.
        node.wash = diagram::wash(lit, held);
        diagram::node(surface, rect, &node, look.ground);
        if item.2 == 2 {
            super::super::super::paint::fill_rect(
                surface,
                ShellRect {
                    x: rect.x,
                    y: rect.y + 2,
                    w: scaled(&th, 2),
                    h: rect.h - 4,
                },
                kit::faded(look.ground, th.ink_faint, node.strength),
            );
        }
        if k == last && end != Work::Waiting {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                rect.right() as f32 - size / 2.0 - 2.0,
                rect.y as f32 + rect.h as f32 / 2.0,
                size,
                end,
                look,
                th.card,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => ITEMS[c].5,
        None => match look.state {
            ShellPartStateV1::Running => "ゲストが回数を数えています（displayos、直近 10 秒）",
            ShellPartStateV1::Done => "swapd → 入れ替え → displayos: 入れました",
            ShellPartStateV1::Failed => "swapd → 入れ替え → displayos: 戻しました",
            _ => "線は使うつながり。節を選ぶと、その線だけが明るくなります",
        },
    };
    let style = diagram::note(
        &th,
        if end == Work::Failed && chosen.is_none() {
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
    diagram::moving(
        look,
        diagram::drawn_ms(4),
        work(look.state).2 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    // The agents and the ways: what the keyboard steps through (eight at
    // most); the resources are shown by the lines that reach them.
    let mut out = Controls::NONE;
    for item in ITEMS.iter().take(8) {
        out.push(item_rect(th, r, item));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, 8, now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-graph",
    group: ShellPartGroupV1::Graphs,
    name: "つながりの図",
    role: "者（ゲスト、ホスト、swapd、pkgd）、道具（mcpfs、回数を数える、KLog2、比べる、pkg add、入れ替え）、資源（displayos、複製した VM、置き場、世代）を 3 列に並べ、使うつながりを線で結ぶ。記録の仕事の道を太く、選んだ節の線を明るく",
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

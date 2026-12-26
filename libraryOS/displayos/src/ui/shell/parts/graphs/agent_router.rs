//! agent-router（頼みの振り分け）: where Claude Code in the guest sends
//! each kind of request — a build to Claude on the host, something to put
//! in to the package service, a swap to the supervisor, and anything
//! outside the decided range to the person — through one point that holds
//! the rules. The way of the request the record is about is drawn in once
//! through the point; a ring turns at the one answering while it answers,
//! and a mark lands when it answered or refused. Picking a request says
//! the rule that sent it there.

use super::super::super::layout::ShellRect;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Node, Side, Stroke, Work};

/// A request: its words, where it goes, and the rule that sends it there.
type Request = (&'static str, usize, &'static str);

const REQUESTS: [Request; 4] = [
    (
        "ビルドして",
        0,
        "ビルドと検査はホストで（ゲストより約 36 倍速い）",
    ),
    ("rg を入れて", 1, "入れるものはパッケージの道具を通す"),
    ("替えて", 2, "動かしたままの入れ替えは監督が受け持つ"),
    ("権限を広げて", 3, "権限を広げる変更は範囲の外。本人に聞く"),
];

/// Where requests go.
const PLACES: [(Actor, &str); 4] = [
    (Actor::Host, "ホスト"),
    (Actor::Pkgd, "pkgd"),
    (Actor::Swapd, "swapd"),
    (Actor::Me, "本人"),
];

/// The request the record is about in `state`, and how it stands.
fn routed(state: ShellPartStateV1) -> Option<(usize, Work)> {
    match state {
        ShellPartStateV1::Running => Some((1, Work::Running)),
        ShellPartStateV1::Done => Some((1, Work::Done)),
        ShellPartStateV1::Failed => Some((2, Work::Failed)),
        _ => None,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

fn row_y(th: &ShellThemeV1, r: ShellRect, at: usize) -> i32 {
    let f = diagram::frame(th, r);
    let h = scaled(th, 18);
    f.body.y + (f.body.h - h) * at as i32 / 3
}

fn request_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    ShellRect {
        x: f.body.x,
        y: row_y(th, r, at),
        w: scaled(th, 76),
        h: scaled(th, 18),
    }
}

fn place_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = scaled(th, 64);
    ShellRect {
        x: f.body.right() - w,
        y: row_y(th, r, at),
        w,
        h: scaled(th, 18),
    }
}

fn hub_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    let (w, h) = (scaled(th, 56), scaled(th, 30));
    ShellRect {
        x: f.body.x + (f.body.w - w) / 2,
        y: f.body.y + (f.body.h - h) / 2,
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
    diagram::head(surface, f.head, "頼みの振り分け", "ゲストの Claude が回す");
    let (chosen, chose_t) = diagram::chosen(look);
    let now = routed(look.state);
    let hub = hub_rect(&th, r);
    let into = |at: usize| {
        let y = hub.y as f32 + hub.h as f32 * (at as f32 + 1.0) / 5.0;
        ((hub.x) as f32, y)
    };
    let out_of = |at: usize| {
        let y = hub.y as f32 + hub.h as f32 * (at as f32 + 1.0) / 5.0;
        (hub.right() as f32, y)
    };
    for (at, (_, to, _)) in REQUESTS.iter().enumerate() {
        let req = request_rect(&th, r, at);
        let dest = place_rect(&th, r, *to);
        let lit = now.is_some_and(|(k, _)| k == at) || chosen == Some(at);
        let fade = if chosen.is_some() && chosen != Some(at) {
            1.0 - 0.5 * chose_t
        } else {
            1.0
        };
        let quiet = Stroke::quiet(&th).faded(fade);
        let a = diagram::port(req, Side::Right);
        let b = into(at);
        let c = out_of(*to);
        let d = diagram::port(dest, Side::Left);
        // Each line turns at its own place, so that no two run together.
        let mid_in = a.0 + (b.0 - a.0) * (0.3 + 0.13 * at as f32);
        let mid_out = c.0 + (d.0 - c.0) * (0.3 + 0.13 * *to as f32);
        let first = [a, (mid_in, a.1), (mid_in, b.1), b];
        let second = [c, (mid_out, c.1), (mid_out, d.1), d];
        diagram::path(surface, &first, quiet.bare(), diagram::drawn(look, 0));
        diagram::path(surface, &second, quiet, diagram::drawn(look, 2));
        if lit {
            let (color, dashed) = match now {
                Some((k, work)) if k == at => (
                    diagram::work_color(&th, work, look.live),
                    work == Work::Failed,
                ),
                _ => (look.live, false),
            };
            let stroke = Stroke::strong(color);
            let stroke = if dashed { stroke.dashed() } else { stroke };
            let t = if look.trying {
                chose_t
            } else {
                diagram::drawn(look, 1)
            };
            diagram::path(surface, &first, stroke.bare(), (t * 2.0).min(1.0));
            diagram::path(surface, &second, stroke, (t * 2.0 - 1.0).clamp(0.0, 1.0));
        }
    }
    // The point that holds the rules.
    let mut node = Node::plain(&th, "規則");
    node.ink = th.ink;
    node.edge = look.live;
    node.edge_alpha = 160;
    diagram::node(surface, hub, &node, look.ground);
    for (at, (words, _, _)) in REQUESTS.iter().enumerate() {
        let rect = request_rect(&th, r, at);
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at) || now.is_some_and(|(k, _)| k == at);
        let mut node = Node::plain(&th, words);
        node.ink = if on { th.ink } else { th.ink_soft };
        node.wash = diagram::wash(lit, held);
        if on {
            node.edge = look.live;
            node.edge_alpha = 220;
        }
        let (_, s) = diagram::appear(&th, look, at);
        node.strength = s;
        diagram::node(surface, rect, &node, look.ground);
    }
    for (at, (who, name)) in PLACES.iter().enumerate() {
        let rect = place_rect(&th, r, at);
        let mut node = Node::of(&th, *who, name);
        let here = now.filter(|(k, _)| REQUESTS[*k].1 == at);
        let picked = chosen.is_some_and(|c| REQUESTS[c].1 == at);
        node.ink = if here.is_some() || picked {
            th.ink
        } else {
            th.ink_soft
        };
        if let Some((_, work)) = here {
            node.edge = diagram::work_color(&th, work, look.live);
            node.edge_alpha = 220;
        } else if picked {
            node.edge = look.live;
            node.edge_alpha = 220;
        }
        let (_, s) = diagram::appear(&th, look, at + 2);
        node.strength = s;
        diagram::node(surface, rect, &node, look.ground);
        if let Some((_, work)) = here {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                rect.right() as f32 - size / 2.0 - 3.0,
                (rect.y + rect.h / 2) as f32,
                size,
                work,
                look,
                th.card,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => REQUESTS[c].2,
        None => match look.state {
            ShellPartStateV1::Running => "rg を入れて → pkgd: 照合しています",
            ShellPartStateV1::Done => "rg を入れて → pkgd: 入れました（範囲の中）",
            ShellPartStateV1::Failed => "替えて → swapd: 断った。動いているものは変えていない",
            _ => "頼みを選ぶと、その行き先を決めた規則が出ます",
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
    diagram::moving(
        look,
        diagram::drawn_ms(5),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..REQUESTS.len() {
        out.push(request_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, REQUESTS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-router",
    group: ShellPartGroupV1::Graphs,
    name: "頼みの振り分け",
    role: "ゲストの Claude が頼みをどこへ回すか（ビルドはホスト、入れるものは pkgd、入れ替えは監督、範囲の外は本人）を、規則の点を通る線で描く。記録の頼みの道を一度描き、答える先で輪が回り、終わると印",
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

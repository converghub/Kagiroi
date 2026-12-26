//! memory-graph（記憶の図）: an agent's memories as nodes and the
//! references between them as lines. Picking a memory lights it and the
//! ones it refers to or is referred from, and fades the rest; the line
//! under the graph says what it holds. A memory just kept comes in with its
//! lines drawn to what it refers to.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common;

/// The memories: name, place (column, row), and what it holds.
const NODES: [(&str, (u8, u8), &str); 6] = [
    ("画面の描き方", (0, 0), "GPU を使えないときは CPU で描く"),
    (
        "画面の大きさ",
        (0, 1),
        "起動のときに選べる。上限は 3840x2160",
    ),
    ("起動の道具", (1, 0), "Cargo と QEMU は broker から起動する"),
    (
        "カーネルの役目",
        (1, 1),
        "資源の保護と分離だけ。画面や通信は外のサービス",
    ),
    (
        "作業の手順",
        (2, 0),
        "docs/ops/runbooks にある。変えたら文書も直す",
    ),
    (
        "サービスの場所",
        (2, 1),
        "libraryOS の下。一覧は README にある",
    ),
];
/// The references between memories.
const LINKS: [(usize, usize); 6] = [(0, 1), (1, 2), (2, 3), (2, 4), (3, 4), (3, 5)];
/// The memory kept last, in the cell of `Done`.
const KEPT: usize = 5;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 108))
}

fn node_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let (col, row) = NODES[at].1;
    let w = scaled(th, 108);
    let gap = (r.w - w * 3) / 2;
    ShellRect {
        x: r.x + (w + gap) * i32::from(col),
        y: r.y + common::head_h(th) + scaled(th, 2) + i32::from(row) * scaled(th, 36),
        w,
        h: scaled(th, 20),
    }
}

/// Where a line between two nodes meets each: the middle of the sides that
/// face each other.
fn ends(a: ShellRect, b: ShellRect) -> ((f32, f32), (f32, f32)) {
    if a.x == b.x {
        let (top, bottom) = if a.y < b.y { (a, b) } else { (b, a) };
        (common::end(top, true), common::end(bottom, false))
    } else {
        let (left, right) = if a.x < b.x { (a, b) } else { (b, a) };
        (common::side(left, true), common::side(right, false))
    }
}

fn linked(at: usize, other: usize) -> bool {
    LINKS
        .iter()
        .any(|(a, b)| (*a == at && *b == other) || (*b == at && *a == other))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let off = look.state == ShellPartStateV1::Disabled;
    let _ = common::head(surface, r, "Kagiroi の記憶", Some("線は参照"), 0);
    let picked = if look.trying {
        (look.value > 0).then(|| usize::from(look.value - 1))
    } else if look.state == ShellPartStateV1::Hover {
        Some(2)
    } else {
        None
    };
    let t = if look.trying {
        look.value_out(MOVE_MS)
    } else if look.state == ShellPartStateV1::Hover {
        look.out(0, TOUCH_MS)
    } else {
        1.0
    };
    let fresh = look.state == ShellPartStateV1::Done && !look.trying;
    let come = if fresh { look.out(0, SHOW_MS) } else { 1.0 };
    let near = |at: usize| picked.is_none_or(|p| p == at || linked(p, at));
    let (lc, la) = common::rest_line(&th);
    for (a, b) in LINKS {
        let (pa, pb) = ends(node_rect(&th, r, a), node_rect(&th, r, b));
        let lit = picked.is_some_and(|p| p == a || p == b);
        let faint = picked.is_some() && !lit;
        let new = fresh && (a == KEPT || b == KEPT);
        let (color, alpha) = if lit {
            (look.live, (120.0 + 110.0 * t) as u8)
        } else if new {
            (th.ok, 200)
        } else {
            (
                lc,
                (f32::from(la) * if faint { 1.0 - 0.6 * t } else { 1.0 }) as u8,
            )
        };
        // A new memory's lines draw from it to what it refers to.
        let (from, to) = if b == KEPT { (pb, pa) } else { (pa, pb) };
        common::line_part(
            surface,
            from,
            to,
            if new { come } else { 1.0 },
            if lit { 1.8 } else { 1.2 },
            color,
            alpha,
        );
    }
    for (at, (name, _, _)) in NODES.iter().enumerate() {
        let rect = node_rect(&th, r, at);
        let close = near(at);
        let strength = if off {
            0.5
        } else if close {
            1.0
        } else {
            1.0 - 0.55 * t
        };
        let new = fresh && at == KEPT;
        let edge = if picked == Some(at) {
            (look.live, 220)
        } else if new {
            (th.ok, (200.0 * come) as u8)
        } else {
            common::rest_line(&th)
        };
        let (lit, held) = if look.trying {
            common::touch(look, at as u8)
        } else {
            (0.0, false)
        };
        let wash = if held { 26 } else { (14.0 * lit) as u8 };
        common::node(
            surface,
            rect,
            name,
            kit::faded(look.ground, th.ink, strength * if new { come } else { 1.0 }),
            edge,
            wash,
        );
    }
    let says = |v: u16| -> &'static str {
        if v > 0 {
            NODES[usize::from(v - 1).min(NODES.len() - 1)].2
        } else if off {
            "記憶を使わない設定。図は読むだけ"
        } else if fresh {
            "「サービスの場所」を覚え、カーネルの役目につないだ"
        } else {
            "記憶を選ぶと、参照し合う記憶が明るくなる"
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        common::was(look).map(says),
        says(value),
        th.text(11, th.ink_soft),
        common::value_t(look),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    for at in 0..NODES.len() {
        out.push(node_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "memory-graph",
    group: ShellPartGroupV1::Decisions,
    name: "記憶の図",
    role: "エージェントの記憶を節、参照を線にして示す。記憶を選ぶとそれと参照し合う記憶が明るくなり、ほかは淡くなる。新しく覚えた記憶は、参照する先へ線が引かれて入る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

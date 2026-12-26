//! agent-state-machine（状態の移り）: the states a swap goes through, named
//! after the events of the supervisor's record — waiting, asked, swapping,
//! on trial, put in, taken back, stopped — and the moves between them; and,
//! by a switch in the sample to try, the states a package goes through in
//! the package service. The state the record is in is drawn strong with the
//! way it came; a ring turns on it only while it is the trial that waits
//! for word of health.

use super::super::super::layout::ShellRect;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Node, Side, Stroke, Work};

/// A state: its name, where it stands (column, row), and what the record
/// calls it.
type Place = (&'static str, i32, i32, &'static str);

/// How a move is drawn: straight between the two, or back to the first
/// state along the bottom.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Straight,
    Back,
}

struct Machine {
    title: &'static str,
    places: [Place; 7],
    count: usize,
    moves: &'static [(usize, usize, Way)],
}

const SWAP: Machine = Machine {
    title: "入れ替えの状態",
    places: [
        ("待機", 0, 0, "待機 · まだ何も頼まれていない"),
        (
            "頼まれた",
            1,
            0,
            "頼まれた · swap_requested。次の確定で替える",
        ),
        (
            "入れ替え中",
            2,
            0,
            "入れ替え中 · swapping（監督は supervisor_swapping）",
        ),
        (
            "試用",
            3,
            0,
            "試用 · started。20 秒のうちに正常の知らせを待つ",
        ),
        (
            "止まった",
            1,
            1,
            "止まった · outcome_unknown、stopped。人の判断が要る",
        ),
        (
            "戻した",
            2,
            1,
            "戻した · rolled_back。前の版と入れ替え前の状態で続ける",
        ),
        ("入れた", 3, 1, "入れた · applied。再起動なし"),
    ],
    count: 7,
    moves: &[
        (0, 1, Way::Straight),
        (1, 2, Way::Straight),
        (2, 3, Way::Straight),
        (2, 4, Way::Straight),
        (3, 5, Way::Straight),
        (3, 6, Way::Straight),
        (5, 0, Way::Back),
        (6, 0, Way::Back),
    ],
};

const PACKAGE: Machine = Machine {
    title: "パッケージの状態",
    places: [
        ("届いた", 0, 0, "届いた · installed。束が置き場に入った"),
        ("照合", 1, 0, "照合 · sha256 と署名を説明書きと照らす"),
        ("判定", 2, 0, "判定 · 6 条件で、自動か確認待ちかを決める"),
        (
            "世代に追加",
            3,
            0,
            "世代に追加 · 新しい世代を作る。前の世代は残る",
        ),
        ("合わない", 1, 1, "合わない · 照合で違った。何も入れない"),
        ("確認待ち", 2, 1, "確認待ち · 範囲の外。本人の答えを待つ"),
        ("断った", 3, 1, "断った · 本人か pkgd が断った"),
    ],
    count: 7,
    moves: &[
        (0, 1, Way::Straight),
        (1, 2, Way::Straight),
        (2, 3, Way::Straight),
        (1, 4, Way::Straight),
        (2, 5, Way::Straight),
        (5, 3, Way::Straight),
        (5, 6, Way::Straight),
    ],
};

/// The value bit of the sample to try that shows the package's states.
const PACKAGE_BIT: u16 = 0x10;

/// The machine shown and the node chosen in `look`.
fn machine(look: &PartLook) -> &'static Machine {
    if look.trying && look.value & PACKAGE_BIT != 0 {
        &PACKAGE
    } else {
        &SWAP
    }
}

/// The way the record went in `state` (states by place), and how the last
/// one stands.
fn went(state: ShellPartStateV1) -> (&'static [usize], Work) {
    match state {
        ShellPartStateV1::Running => (&[0, 1, 2, 3], Work::Running),
        ShellPartStateV1::Done => (&[0, 1, 2, 3, 6], Work::Done),
        ShellPartStateV1::Failed => (&[0, 1, 2, 3, 5], Work::Failed),
        _ => (&[0], Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn place_rect(th: &ShellThemeV1, r: ShellRect, place: &Place) -> ShellRect {
    let f = diagram::frame(th, r);
    let col_w = f.body.w / 4;
    let w = col_w - scaled(th, 4);
    let h = scaled(th, 20);
    let row_step = scaled(th, 44);
    ShellRect {
        x: f.body.x + col_w * place.1 + (col_w - w) / 2,
        y: f.body.y + scaled(th, 4) + row_step * place.2,
        w,
        h,
    }
}

fn switch_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = widgets::button_width(th, "パッケージ");
    let h = scaled(th, 20);
    ShellRect {
        x: f.body.x,
        y: f.body.bottom() - h,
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
    let m = machine(look);
    let is_swap = core::ptr::eq(m, &SWAP);
    diagram::head(
        surface,
        f.head,
        m.title,
        if is_swap {
            "記録の event の名前で"
        } else {
            "pkgd が決める"
        },
    );
    let chosen = if look.trying {
        usize::from(look.value & 0x0F).checked_sub(1)
    } else {
        None
    };
    let chose_t = if look.trying {
        look.value_out(super::super::super::motion::MOVE_MS)
    } else {
        1.0
    };
    let (way, end) = if is_swap {
        went(look.state)
    } else {
        (&[][..], Work::Waiting)
    };
    let on_way = |a: usize, b: usize| way.windows(2).any(|w| w[0] == a && w[1] == b);
    let color = diagram::work_color(&th, end, look.live);
    let bus_y = (place_rect(&th, r, &m.places[4]).bottom() + scaled(&th, 10)) as f32;
    for (k, (a, b, how)) in m.moves.iter().enumerate() {
        let (ra, rb) = (
            place_rect(&th, r, &m.places[*a]),
            place_rect(&th, r, &m.places[*b]),
        );
        let (pa, pb) = (&m.places[*a], &m.places[*b]);
        let strong = on_way(*a, *b);
        let near = chosen.is_some_and(|c| c == *a || c == *b);
        let stroke = if strong {
            let s = Stroke::strong(color);
            if end == Work::Failed && *b == *way.last().unwrap_or(&0) {
                s.dashed()
            } else {
                s
            }
        } else if near {
            Stroke::strong(look.live).faded(0.4 + 0.6 * chose_t)
        } else if *how == Way::Back {
            Stroke::quiet(&th).dashed()
        } else {
            Stroke::quiet(&th)
        };
        let drawn = diagram::drawn(look, k);
        match how {
            Way::Back => {
                let start = (ra.x as f32 + ra.w as f32 * 0.5, ra.bottom() as f32);
                let end_x = rb.x as f32 + rb.w as f32 * if *a == 5 { 0.35 } else { 0.6 };
                let points = [
                    start,
                    (start.0, bus_y + if *a == 5 { 0.0 } else { 4.0 }),
                    (end_x, bus_y + if *a == 5 { 0.0 } else { 4.0 }),
                    (end_x, rb.bottom() as f32),
                ];
                diagram::path(surface, &points, stroke, drawn);
            }
            Way::Straight => {
                let points = if pa.2 == pb.2 {
                    let dir = if pb.1 > pa.1 {
                        (Side::Right, Side::Left)
                    } else {
                        (Side::Left, Side::Right)
                    };
                    [diagram::port(ra, dir.0), diagram::port(rb, dir.1)]
                } else if pa.1 == pb.1 {
                    if pb.2 > pa.2 {
                        [
                            diagram::port(ra, Side::Bottom),
                            diagram::port(rb, Side::Top),
                        ]
                    } else {
                        [
                            diagram::port(ra, Side::Top),
                            diagram::port(rb, Side::Bottom),
                        ]
                    }
                } else if pb.2 > pa.2 {
                    // Down to one side.
                    let (fa, fb) = if pb.1 < pa.1 { (0.2, 0.8) } else { (0.8, 0.2) };
                    [
                        (ra.x as f32 + ra.w as f32 * fa, ra.bottom() as f32),
                        (rb.x as f32 + rb.w as f32 * fb, rb.y as f32),
                    ]
                } else {
                    let (fa, fb) = if pb.1 > pa.1 { (0.8, 0.2) } else { (0.2, 0.8) };
                    [
                        (ra.x as f32 + ra.w as f32 * fa, ra.y as f32),
                        (rb.x as f32 + rb.w as f32 * fb, rb.bottom() as f32),
                    ]
                };
                diagram::path(surface, &points, stroke, drawn);
            }
        }
    }
    // The states.
    for (k, place) in m.places.iter().enumerate().take(m.count) {
        let rect = place_rect(&th, r, place);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let here = way.last() == Some(&k);
        let (_, strength) = diagram::appear(&th, look, k);
        let mut node = Node::plain(&th, place.0);
        node.strength = strength;
        node.ink = if on || here { th.ink } else { th.ink_soft };
        if here {
            node.edge = color;
            node.edge_alpha = 235;
            node.strong = true;
            node.wash = 26;
        } else if way.contains(&k) {
            node.edge = color;
            node.edge_alpha = 150;
        }
        if on {
            node.edge = look.live;
            node.edge_alpha = 235;
            node.strong = true;
        }
        node.wash = node.wash.saturating_add(diagram::wash(lit, held));
        diagram::node(surface, rect, &node, look.ground);
        if here && end != Work::Waiting {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                rect.right() as f32,
                rect.y as f32,
                size,
                end,
                look,
                look.ground,
            );
        }
    }
    if look.trying {
        let sw = switch_rect(&th, r);
        let (lit, held) = diagram::touch(look, m.count as u8);
        widgets::button(
            surface,
            sw,
            if is_swap {
                "パッケージ"
            } else {
                "入れ替え"
            },
            ButtonLevel::Quiet,
            lit,
            held,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => m.places[c].3,
        None if !is_swap => "pkgd の判定は説明書きと関門の記録から。自己申告ではない",
        None => match look.state {
            ShellPartStateV1::Running => "試用: 2.0.0 が正常を知らせるのを待っています",
            ShellPartStateV1::Done => "入れた: applied · 境目から正常まで 705 ms",
            ShellPartStateV1::Failed => "戻した: 20 秒、正常の知らせなし（3.0.0 → 2.0.0）",
            _ => "待機。状態を選ぶと、記録の event の名前が出ます",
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
    let was = if look.trying
        && look.value != look.was
        && (look.value & PACKAGE_BIT) == (look.was & PACKAGE_BIT)
    {
        Some(said(usize::from(look.was & 0x0F).checked_sub(1)))
    } else {
        None
    };
    diagram::foot(
        surface,
        f.foot,
        was,
        said(chosen),
        style,
        chose_t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(
        look,
        diagram::drawn_ms(SWAP.moves.len()),
        went(look.state).1 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let m = machine(look);
    for place in m.places.iter().take(m.count) {
        out.push(place_rect(th, r, place));
    }
    if look.trying {
        out.push(switch_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let count = 7u16;
    let bit = tried.value & PACKAGE_BIT;
    let control = u16::from(control);
    if control == count {
        // The switch: the other machine, nothing chosen.
        return Some(tried.valued(bit ^ PACKAGE_BIT, now_ms));
    }
    if control > count {
        return None;
    }
    let value = control + 1;
    let now = tried.value & 0x0F;
    Some(tried.valued(bit | if now == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-state-machine",
    group: ShellPartGroupV1::Graphs,
    name: "状態の移り",
    role: "入れ替えの状態（待機、頼まれた、入れ替え中、試用、入れた、戻した、止まった）を記録の event の名前で、移りを矢印で描く。試すセルではパッケージの状態（届いた、照合、判定、世代に追加ほか）に切り替えられる",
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

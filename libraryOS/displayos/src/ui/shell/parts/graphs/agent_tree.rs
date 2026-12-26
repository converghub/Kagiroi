//! agent-tree（作業の木）: the work of the host as a tree — the lead at the
//! root, each agent's lane under it, and each lane's pieces under that —
//! with how each stands at the right. A branch folds and opens when it is
//! pressed: the rows under it go and the rows below close up, eased out.
//! Only the piece the record says is at work has a turning ring.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// A node: its label, whose (for the mark), its depth, its parent, how it
/// stands in words, and what is said of it.
type Twig = (
    &'static str,
    Option<Actor>,
    usize,
    Option<usize>,
    &'static str,
    &'static str,
);

const TREE: [Twig; 8] = [
    (
        "まとめ役",
        Some(Actor::Lead),
        0,
        None,
        "8 本",
        "まとめ役 · ホスト側の担当 8 本に配る。同時に 5 本まで",
    ),
    (
        "parts-graphs",
        Some(Actor::Lane),
        1,
        Some(0),
        "10 / 25",
        "parts-graphs · エージェントの図の組 25 件",
    ),
    (
        "agent-plan",
        None,
        2,
        Some(1),
        "済み",
        "agent-plan · 作業の計画。✓ と時間、見送り",
    ),
    (
        "agent-tree",
        None,
        2,
        Some(1),
        "作業中",
        "agent-tree · この部品。畳むと下の行が詰まる",
    ),
    (
        "live-swap",
        Some(Actor::Lane),
        1,
        Some(0),
        "作業中",
        "live-swap · 監督と画面の中のパネルの入れ替え",
    ),
    (
        "窓の引き継ぎ",
        None,
        2,
        Some(4),
        "作業中",
        "窓の引き継ぎ · DisplayOS が窓と最後の絵を持ち、後継へ渡す",
    ),
    (
        "pkg",
        Some(Actor::Lane),
        1,
        Some(0),
        "残り 3",
        "pkg · ゲストの中の pkg と pkgd",
    ),
    (
        "pkg verify",
        None,
        2,
        Some(6),
        "済み",
        "pkg verify · 置き場の束を説明書きと照らす",
    ),
];

/// The value's bits: which nodes are folded (low byte) and which is
/// chosen (1 + its place, high byte).
fn folded(value: u16) -> u8 {
    (value & 0xFF) as u8
}

fn chosen_of(value: u16) -> Option<usize> {
    usize::from(value >> 8).checked_sub(1)
}

fn has_children(at: usize) -> bool {
    TREE.iter().any(|t| t.3 == Some(at))
}

/// True when node `at` shows with `mask` folded.
fn shows(mask: u8, at: usize) -> bool {
    let mut up = TREE[at].3;
    while let Some(p) = up {
        if mask & (1 << p) != 0 {
            return false;
        }
        up = TREE[p].3;
    }
    true
}

/// The row each shown node takes with `mask` folded.
fn rows_of(mask: u8) -> [Option<usize>; 8] {
    let mut out = [None; 8];
    let mut row = 0;
    for (at, slot) in out.iter_mut().enumerate() {
        if shows(mask, at) {
            *slot = Some(row);
            row += 1;
        }
    }
    out
}

/// How each node stands in `state`.
fn stands(state: ShellPartStateV1, at: usize) -> Work {
    match (state, at) {
        (ShellPartStateV1::Running, 3) => Work::Running,
        (ShellPartStateV1::Done, 3) => Work::Done,
        (ShellPartStateV1::Failed, 5) => Work::Failed,
        _ => Work::Waiting,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn row_h(th: &ShellThemeV1, r: ShellRect) -> i32 {
    diagram::frame(th, r).body.h / TREE.len() as i32
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, row: f32) -> ShellRect {
    let f = diagram::frame(th, r);
    let h = row_h(th, r);
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: f.body.y + libm::roundf(h as f32 * row) as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

fn indent(th: &ShellThemeV1, depth: usize) -> i32 {
    scaled(th, 16) * depth as i32
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "作業の木", "まとめ役 → 担当 → 作業");
    let (now, before, t) = if look.trying {
        (look.value, look.was, look.value_out(MOVE_MS))
    } else {
        (0, 0, 1.0)
    };
    let (new_rows, old_rows) = (rows_of(folded(now)), rows_of(folded(before)));
    let chosen = chosen_of(now);
    // Where each node stands and how strong, between the two foldings.
    let place = |at: usize| -> Option<(f32, f32)> {
        match (old_rows[at], new_rows[at]) {
            (Some(a), Some(b)) => Some((a as f32 + (b as f32 - a as f32) * t, 1.0)),
            (Some(a), None) => Some((a as f32, 1.0 - t)),
            (None, Some(b)) => Some((b as f32, t)),
            (None, None) => None,
        }
    };
    let h = row_h(&th, r);
    let x0 = f.body.x + scaled(&th, 4);
    // The connectors, from each parent down to its children.
    for (at, twig) in TREE.iter().enumerate() {
        let (Some(parent), Some((row, s))) = (twig.3, place(at)) else {
            continue;
        };
        let Some((prow, ps)) = place(parent) else {
            continue;
        };
        let px = (x0 + indent(&th, TREE[parent].2) + scaled(&th, 4)) as f32;
        let py = f.body.y as f32 + h as f32 * (prow + 0.5) + scaled(&th, 5) as f32;
        let cy = f.body.y as f32 + h as f32 * (row + 0.5);
        let cx = (x0 + indent(&th, twig.2) - scaled(&th, 2)) as f32;
        let (_, appear) = diagram::appear(&th, look, at);
        let alpha = (f32::from(diagram::line_alpha(&th)) * s.min(ps) * appear) as u8;
        paint::line(surface, (px, py), (px, cy), 1.0, th.line, alpha);
        paint::line(surface, (px, cy), (cx, cy), 1.0, th.line, alpha);
    }
    for (at, (label, who, depth, _, words, _)) in TREE.iter().enumerate() {
        let Some((row, s)) = place(at) else {
            continue;
        };
        let (_, appear) = diagram::appear(&th, look, at);
        let s = s * appear;
        if s <= 0.0 {
            continue;
        }
        let rect = row_rect(&th, r, row);
        let cy = rect.y + rect.h / 2;
        let control = new_rows[at].map_or(u8::MAX, |row| row as u8);
        let (lit, held) = diagram::touch(look, control);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(
                surface,
                rect,
                scaled(&th, 4),
                th.line,
                (f32::from(wash) * s) as u8,
            );
        }
        let mut x = x0 + indent(&th, *depth);
        // A branch's fold mark: pointing down when open, right when folded.
        if has_children(at) {
            let open = folded(now) & (1 << at) == 0;
            let was_open = folded(before) & (1 << at) == 0;
            let turn = match (was_open, open) {
                (true, false) => t,
                (false, true) => 1.0 - t,
                (false, false) => 1.0,
                (true, true) => 0.0,
            };
            let a = turn * core::f32::consts::FRAC_PI_2;
            let (cxm, cym) = ((x + scaled(&th, 4)) as f32, cy as f32);
            let k = scaled(&th, 3) as f32;
            let rot = |(dx, dy): (f32, f32)| {
                let (sa, ca) = (libm::sinf(-a), libm::cosf(-a));
                (cxm + dx * ca - dy * sa, cym + dx * sa + dy * ca)
            };
            let color = kit::faded(look.ground, th.ink_soft, s);
            paint::line(
                surface,
                rot((-k, -k * 0.5)),
                rot((0.0, k * 0.5)),
                1.4,
                color,
                230,
            );
            paint::line(
                surface,
                rot((0.0, k * 0.5)),
                rot((k, -k * 0.5)),
                1.4,
                color,
                230,
            );
            x += scaled(&th, 12);
        } else {
            x += scaled(&th, 2);
        }
        if let Some(who) = who {
            diagram::glyph(
                surface,
                (x + scaled(&th, 4)) as f32,
                cy as f32,
                scaled(&th, 8) as f32,
                who.shape(),
                who.color(&th),
                s,
            );
            x += scaled(&th, 12);
        }
        let work = stands(look.state, at);
        let ink = if on || work != Work::Waiting {
            th.ink
        } else if *depth == 2 {
            th.ink_soft
        } else {
            th.ink
        };
        let words_w = scaled(&th, 64);
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, ink, s)),
            label,
            rect.right() - words_w - x - scaled(&th, 4),
        );
        let right = rect.right() - scaled(&th, 4);
        let shown_words = match work {
            Work::Done => "済み",
            Work::Failed => "止まった",
            _ => words,
        };
        let word_color = match work {
            Work::Failed => th.attention,
            Work::Running => th.ink,
            _ => th.ink_faint,
        };
        let mark_w = if work != Work::Waiting {
            scaled(&th, 14)
        } else {
            0
        };
        diagram::fit_right(
            surface,
            right - mark_w,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, word_color, s)),
            shown_words,
            words_w - mark_w,
        );
        if work != Work::Waiting {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                right as f32 - size / 2.0,
                cy as f32,
                size,
                work,
                look,
                look.ground,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => TREE[c].5,
        None => match look.state {
            ShellPartStateV1::Running => "agent-tree を作っています（parts-graphs）",
            ShellPartStateV1::Done => "agent-tree が済みました",
            ShellPartStateV1::Failed => "窓の引き継ぎが止まりました。live-swap の担当が報告します",
            _ => "枝を押すと畳み、もう一度押すと開きます",
        },
    };
    let failed = look.state == ShellPartStateV1::Failed && chosen.is_none();
    let style = diagram::note(&th, if failed { th.attention } else { th.ink_soft });
    let old = (look.trying && look.value != look.was).then(|| said(chosen_of(look.was)));
    diagram::foot(surface, f.foot, old, said(chosen), style, t, look.ground);
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(
        look,
        diagram::appear_ms(TREE.len()),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let mask = if look.trying { folded(look.value) } else { 0 };
    for row in rows_of(mask).iter().flatten() {
        out.push(row_rect(th, r, *row as f32));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let rows = rows_of(folded(tried.value));
    let at = rows
        .iter()
        .position(|row| *row == Some(usize::from(control)))?;
    let mask = folded(tried.value);
    let chosen = chosen_of(tried.value);
    let (mask, chosen) = if has_children(at) {
        if mask & (1 << at) != 0 {
            (mask & !(1 << at), None)
        } else {
            (mask | (1 << at), Some(at))
        }
    } else if chosen == Some(at) {
        (mask, None)
    } else {
        (mask, Some(at))
    };
    let value = u16::from(mask) | (chosen.map_or(0, |c| c as u16 + 1) << 8);
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-tree",
    group: ShellPartGroupV1::Graphs,
    name: "作業の木",
    role: "まとめ役を根に、担当のレーン、その下の作業を木で並べ、右に今の段階を書く。枝を押すと畳み、下の行が詰まる。輪は記録が作業中と言う作業だけで回る",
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

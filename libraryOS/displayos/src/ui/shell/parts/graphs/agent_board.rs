//! agent-board（作業の板）: the self-improvement line's work in columns —
//! waiting, at work, waiting for review, done — one card a piece, with how
//! far it is under its name. When the record says a piece moved on, its
//! card slides to the top of its new column and the cards there make room,
//! eased out (never on a spring: the words would shimmer). A ring turns on
//! a card only while its record says it works; a card that stopped has a
//! cross. Picking a card says who has it and where it stands.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The columns.
const COLUMNS: [&str; 4] = ["待ち", "作業中", "確認待ち", "済み"];

/// A card: its name, how far it is, and what the line under the board
/// says of it.
type Card = (&'static str, &'static str, &'static str);

const CARDS: [Card; 8] = [
    (
        "decisions",
        "0 / 32",
        "decisions の組 32 件 · 未起動。基点は 99a5e08",
    ),
    ("起動", "整理の後", "世代からの起動 · カーネルの整理のあと"),
    (
        "graphs",
        "7 / 25",
        "graphs の組 25 件 · parts-graphs が 1 件ずつ",
    ),
    (
        "引き継ぎ",
        "live-swap",
        "窓の引き継ぎ · DisplayOS が窓と最後の絵を持ち、後継に渡す",
    ),
    ("統合", "本人", "master への統合と push · 本人の確認のあと"),
    ("base", "26 / 26", "base 26 件 · 99a5e08 · check 5 段合格"),
    ("runs", "25 / 25", "runs 25 件 · 425ec98 · check 5 段合格"),
    (
        "overlay",
        "22 / 22",
        "overlay 22 件 · bc76504 · check 5 段合格",
    ),
];

/// The board at rest.
const BOARD: [&[usize]; 4] = [&[0, 1], &[2, 3], &[4], &[5, 6, 7]];

/// The board after the change of `state`, the card that moved (or stands
/// out), and how it stands.
fn after(state: ShellPartStateV1) -> ([&'static [usize]; 4], Option<usize>, Work) {
    match state {
        ShellPartStateV1::Running => ([&[1], &[0, 2, 3], &[4], &[5, 6, 7]], Some(0), Work::Running),
        ShellPartStateV1::Done => ([&[0, 1], &[3], &[2, 4], &[5, 6, 7]], Some(2), Work::Done),
        ShellPartStateV1::Failed => (BOARD, Some(3), Work::Failed),
        _ => (BOARD, None, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn column_rect(th: &ShellThemeV1, r: ShellRect, col: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let gap = scaled(th, 4);
    let w = (f.body.w - gap * 3) / 4;
    ShellRect {
        x: f.body.x + (w + gap) * col as i32,
        y: f.body.y,
        w,
        h: f.body.h,
    }
}

/// The slot `row` of column `col`.
fn slot(th: &ShellThemeV1, r: ShellRect, col: usize, row: usize) -> ShellRect {
    let c = column_rect(th, r, col);
    let top = c.y + scaled(th, 16);
    let h = scaled(th, 28);
    let step = h + scaled(th, 4);
    ShellRect {
        x: c.x + scaled(th, 3),
        y: top + step * row as i32,
        w: c.w - scaled(th, 6),
        h,
    }
}

/// Where card `card` stands on `board`.
fn place_of(board: &[&[usize]; 4], card: usize) -> Option<(usize, usize)> {
    board
        .iter()
        .enumerate()
        .find_map(|(col, cards)| cards.iter().position(|c| *c == card).map(|row| (col, row)))
}

/// Every card's rectangle in `look`, between the board before and after.
fn card_rects(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> [Option<ShellRect>; 8] {
    let (board, _, _) = after(look.state);
    let t = if look.trying || look.state == ShellPartStateV1::Idle {
        1.0
    } else {
        look.out(0, SHOW_MS + MOVE_MS)
    };
    core::array::from_fn(|card| {
        let (c1, r1) = place_of(&board, card)?;
        let to = slot(th, r, c1, r1);
        let from = place_of(&BOARD, card).map_or(to, |(c0, r0)| slot(th, r, c0, r0));
        let lerp = |a: i32, b: i32| a + libm::roundf((b - a) as f32 * t) as i32;
        Some(ShellRect {
            x: lerp(from.x, to.x),
            y: lerp(from.y, to.y),
            ..to
        })
    })
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "作業の板", "自己改善の線 · 12-08");
    let (chosen, chose_t) = diagram::chosen(look);
    let (board, mover, work) = after(look.state);
    // The columns: their names and counts over a faint ground.
    for (col, name) in COLUMNS.iter().enumerate() {
        let c = column_rect(&th, r, col);
        paint::fill_round_rect(surface, c, scaled(&th, 5), th.line, 10);
        let count = super::super::super::format::text(format_args!("{}", board[col].len()));
        let cy = c.y + scaled(&th, 8);
        let _ = diagram::fit(
            surface,
            c.x + scaled(&th, 4),
            th.text_top(cy, 11),
            diagram::note(&th, th.ink_soft),
            name,
            c.w - scaled(&th, 18),
        );
        diagram::fit_right(
            surface,
            c.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, th.ink_faint)),
            count.as_str(),
            scaled(&th, 14),
        );
    }
    // The cards: the one that moves last, so that it goes over the others.
    let rects = card_rects(&th, r, look);
    let mut order: [usize; 8] = core::array::from_fn(|k| k);
    if let Some(m) = mover {
        order.sort_by_key(|k| *k == m);
    }
    for card in order {
        let Some(rect) = rects[card] else {
            continue;
        };
        let (name, progress, _) = CARDS[card];
        let (lit, held) = diagram::touch(look, card as u8);
        let on = chosen == Some(card);
        let stands_out = mover == Some(card);
        let done_col = place_of(&board, card).is_some_and(|(c, _)| c == 3);
        paint::fill_round_rect(surface, rect, scaled(&th, 4), th.card, 255);
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, rect, scaled(&th, 4), th.line, wash);
        }
        let edge = if on {
            (look.live, 235)
        } else if stands_out {
            (diagram::work_color(&th, work, look.live), 210)
        } else {
            (th.line, diagram::line_alpha(&th))
        };
        paint::stroke_round_rect(surface, rect, scaled(&th, 4), edge.0, edge.1);
        if on || stands_out {
            paint::stroke_round_rect(
                surface,
                kit::grown(rect, -1),
                scaled(&th, 3),
                edge.0,
                edge.1 / 2,
            );
        }
        let pad = scaled(&th, 4);
        let mark_room = if stands_out { scaled(&th, 12) } else { 0 };
        let ink = if done_col { th.ink_soft } else { th.ink };
        let _ = diagram::fit(
            surface,
            rect.x + pad,
            th.text_top(rect.y + rect.h / 3 + 1, 11),
            diagram::note(&th, ink),
            name,
            rect.w - pad * 2 - mark_room,
        );
        let _ = diagram::fit(
            surface,
            rect.x + pad,
            th.text_top(rect.y + rect.h * 3 / 4 - 1, 11),
            kit::digits(diagram::note(&th, th.ink_faint)),
            progress,
            rect.w - pad * 2,
        );
        if stands_out && work != Work::Waiting {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                (rect.right() - pad) as f32 - size / 2.0,
                (rect.y + rect.h / 3 + 1) as f32,
                size,
                work,
                look,
                th.card,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => CARDS[c].2,
        None => match look.state {
            ShellPartStateV1::Running => "decisions を始めました（作業中へ）",
            ShellPartStateV1::Done => "graphs が確認待ちへ。統合は本人の確認のあと",
            ShellPartStateV1::Failed => {
                "窓の引き継ぎが止まりました。原因の分からない退行で報告待ち"
            }
            _ => "札を選ぶと、持ち主と今の段階が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if work == Work::Failed && chosen.is_none() {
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
        SHOW_MS + MOVE_MS,
        after(look.state).2 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let rects = card_rects(th, r, look);
    for rect in rects.into_iter().flatten() {
        out.push(rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, CARDS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-board",
    group: ShellPartGroupV1::Graphs,
    name: "作業の板",
    role: "自己改善の線の仕事を、待ち・作業中・確認待ち・済みの列に札で並べる。記録が進んだと言う札だけが新しい列の先頭へ滑り、輪はその札が作業中の間だけ回る",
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

//! fan-out-grid（並べて試す）: one request tried three ways at once — the
//! host built three candidates for the same fix, and each ran beside the
//! baseline on its own cloned VM — as a grid of what each measured. A cell
//! fills in, eased, when its result comes in; the cell being measured has
//! a ring while the record says it runs, the cells after it wait. Every
//! verdict is a word and a mark as well as a color.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The columns: their names and widths (at the normal text size).
const COLUMNS: [(&str, i32); 5] = [
    ("check", 30),
    ("accept4", 52),
    ("フォーム", 46),
    ("画面", 30),
    ("判定", 40),
];

/// How a cell came out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Came {
    Good,
    Worse,
    Bad,
    Plain,
}

/// A row: its name, what it is, its cells.
type Row = (&'static str, &'static str, [(&'static str, Came); 5]);

const ROWS: [Row; 4] = [
    (
        "基準",
        "基準 · 今入っている displayos。複製した VM 1 台目",
        [
            ("—", Came::Plain),
            ("5,000/秒", Came::Bad),
            ("2.43 秒", Came::Plain),
            ("—", Came::Plain),
            ("基準", Came::Plain),
        ],
    ),
    (
        "A 待つ形",
        "候補 A · 接続が来るまで待つ形に（poll）。11.3 秒でビルド",
        [
            ("合格", Came::Good),
            ("0", Came::Good),
            ("2.42 秒", Came::Good),
            ("一致", Came::Good),
            ("送る", Came::Good),
        ],
    ),
    (
        "B 眠る",
        "候補 B · 確かめる間に 10 ms 眠る。回数は減るが残る",
        [
            ("合格", Came::Good),
            ("100/秒", Came::Worse),
            ("2.44 秒", Came::Plain),
            ("一致", Came::Good),
            ("劣る", Came::Worse),
        ],
    ),
    (
        "C epoll",
        "候補 C · epoll に替える。画面の表示がずれた",
        [
            ("合格", Came::Good),
            ("0", Came::Good),
            ("2.61 秒", Came::Worse),
            ("ずれ", Came::Bad),
            ("落ちた", Came::Bad),
        ],
    ),
];

/// How many cells of each row have come in, by state (the rest wait), and
/// whether the first candidate fails its screen (no candidate passes).
fn came_in(state: ShellPartStateV1) -> ([usize; 4], bool) {
    match state {
        ShellPartStateV1::Running => ([5, 5, 5, 3], false),
        ShellPartStateV1::Failed => ([5; 4], true),
        _ => ([5; 4], false),
    }
}

/// The cell of row `row` in `state`.
fn cell(state: ShellPartStateV1, row: usize, col: usize) -> (&'static str, Came) {
    let (_, nothing) = came_in(state);
    if nothing && row == 1 && col >= 3 {
        return if col == 3 {
            ("ずれ", Came::Bad)
        } else {
            ("落ちた", Came::Bad)
        };
    }
    if row == 0 && col == 4 {
        return ("基準", Came::Plain);
    }
    ROWS[row].2[col]
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 150))
}

fn name_w(th: &ShellThemeV1, r: ShellRect) -> i32 {
    let f = diagram::frame(th, r);
    f.body.w - COLUMNS.iter().map(|(_, w)| scaled(th, *w)).sum::<i32>()
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + scaled(th, 16);
    let h = (f.body.bottom() - top) / ROWS.len() as i32;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

fn column_x(th: &ShellThemeV1, r: ShellRect, col: usize) -> i32 {
    let f = diagram::frame(th, r);
    f.body.x
        + name_w(th, r)
        + COLUMNS[..col]
            .iter()
            .map(|(_, w)| scaled(th, *w))
            .sum::<i32>()
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(
        surface,
        f.head,
        "並べて試す",
        "同じ頼みを 3 通り · 複製した VM",
    );
    let (chosen, chose_t) = diagram::chosen(look);
    let (counts, nothing) = came_in(look.state);
    // The columns' names.
    let cap_y = th.text_top(f.body.y + scaled(&th, 7), 11);
    let _ = paint::text(
        surface,
        f.body.x + scaled(&th, 2),
        cap_y,
        diagram::note(&th, th.ink_dim),
        "候補",
        name_w(&th, r),
    );
    for (col, (name, w)) in COLUMNS.iter().enumerate() {
        diagram::fit_center(
            surface,
            column_x(&th, r, col) + scaled(&th, *w) / 2,
            cap_y,
            diagram::note(&th, th.ink_dim),
            name,
            scaled(&th, *w) - 2,
        );
    }
    let mut pending_drawn = false;
    for (at, (name, _, _)) in ROWS.iter().enumerate() {
        let row = row_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let sent = at == 1 && !nothing && look.state != ShellPartStateV1::Running;
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        if sent {
            paint::stroke_round_rect(surface, row, scaled(&th, 4), th.ok, 160);
        }
        // Hairlines between rows.
        if at > 0 {
            paint::line(
                surface,
                (f.body.x as f32, row.y as f32 + 0.5),
                (f.body.right() as f32, row.y as f32 + 0.5),
                1.0,
                th.line,
                diagram::line_alpha(&th) / 2,
            );
        }
        let _ = diagram::fit(
            surface,
            row.x + scaled(&th, 4),
            th.text_top(cy, 11),
            diagram::note(&th, if on || sent { th.ink } else { th.ink_soft }),
            name,
            name_w(&th, r) - scaled(&th, 6),
        );
        for (col, (_, w)) in COLUMNS.iter().enumerate() {
            let x = column_x(&th, r, col);
            let cw = scaled(&th, *w);
            if col >= counts[at] {
                // Not in yet: the first such cell is being measured.
                if !pending_drawn && look.state == ShellPartStateV1::Running {
                    pending_drawn = true;
                    let size = scaled(&th, 9) as f32;
                    diagram::work_mark(
                        surface,
                        (x + cw / 2) as f32,
                        cy as f32,
                        size,
                        Work::Running,
                        look,
                        look.ground,
                    );
                } else {
                    diagram::fit_center(
                        surface,
                        x + cw / 2,
                        th.text_top(cy, 11),
                        diagram::note(&th, th.ink_dim),
                        "待ち",
                        cw,
                    );
                }
                continue;
            }
            let (words, came) = cell(look.state, at, col);
            // A cell that came in with this state fades in, one after
            // another along the row.
            let fresh =
                look.state == ShellPartStateV1::Running && col + 1 == counts[at] && !look.trying;
            let s = if fresh {
                look.out(STAGGER_MS * at as u64, SHOW_MS)
            } else {
                1.0
            };
            let color = match came {
                Came::Good => th.ok,
                Came::Worse => th.ink_soft,
                Came::Bad => th.attention,
                Came::Plain => th.ink_soft,
            };
            let mark = match came {
                Came::Good if col == 4 => Some(kit::Mark::Check),
                Came::Bad if col == 4 => Some(kit::Mark::Cross),
                _ => None,
            };
            let mark_w = if mark.is_some() { scaled(&th, 11) } else { 0 };
            let tw = paint::measure(words, diagram::note(&th, color)).min(cw - mark_w);
            let left = x + (cw - tw - mark_w) / 2;
            if let Some(which) = mark {
                let size = scaled(&th, 8) as f32;
                kit::mark(
                    surface,
                    left as f32,
                    cy as f32 - size / 2.0,
                    size,
                    which,
                    1.0,
                    kit::faded(look.ground, color, s),
                );
            }
            let style = if col == 1 || col == 2 {
                kit::digits(diagram::note(
                    &th,
                    kit::faded(
                        look.ground,
                        if came == Came::Plain { th.ink } else { color },
                        s,
                    ),
                ))
            } else {
                diagram::note(
                    &th,
                    kit::faded(
                        look.ground,
                        if came == Came::Plain { th.ink } else { color },
                        s,
                    ),
                )
            };
            let _ = diagram::fit(
                surface,
                left + mark_w,
                th.text_top(cy, 11),
                style,
                words,
                cw - mark_w,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => ROWS[c].1,
        None => match look.state {
            ShellPartStateV1::Running => "C の画面を比べています。ほかは出そろいました",
            ShellPartStateV1::Done => "A を送ります。accept4 が 0 回で、画面も一致",
            ShellPartStateV1::Failed => "どれも基準に届きませんでした。何も送りません",
            _ => "前に試した 3 通り。A を送った。行を選ぶと中身が出ます",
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
        (STAGGER_MS * ROWS.len() as u64 + SHOW_MS).max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..ROWS.len() {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, ROWS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "fan-out-grid",
    group: ShellPartGroupV1::Graphs,
    name: "並べて試す",
    role: "同じ頼みにホストが作った 3 つの候補を、複製した VM で基準と並べて測った格子（check、accept4、フォームまで、画面、判定）。結果が届いた升から埋まり、測っている升だけで輪が回る。判定は言葉と印でも示す",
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

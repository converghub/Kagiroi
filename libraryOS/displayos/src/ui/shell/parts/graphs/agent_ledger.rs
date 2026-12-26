//! agent-ledger（変更の台帳）: every change the agents made to the running
//! system, one line each, joined to the generation it made — when, what,
//! who asked, how it was decided (by itself inside the range, or by the
//! person, with the reason) and how it ended. The verdict is the one handed
//! on by the package service and the supervisor; the ledger only writes it
//! down. A line still being written has a ring and no generation yet; the
//! totals under the lines count what is written.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// How a change was decided, as the verdict handed on says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Auto,
    Asked,
    Back,
}

impl Verdict {
    const fn words(self) -> &'static str {
        match self {
            Self::Auto => "自動",
            Self::Asked => "本人",
            Self::Back => "戻した",
        }
    }
}

/// A line: the guest's clock, the generation, what, who asked, the
/// verdict, and what is said of it.
type Line = (
    &'static str,
    Option<u16>,
    &'static str,
    Actor,
    Verdict,
    &'static str,
);

const LINES: [Line; 5] = [
    (
        "0:50.5",
        Some(41),
        "パネル 1.0.0 が届いた",
        Actor::Pkgd,
        Verdict::Auto,
        "seq 3 · installed · sha256 e2583f6f…",
    ),
    (
        "2:47.8",
        Some(42),
        "パネルを 2.0.0 に",
        Actor::Guest,
        Verdict::Auto,
        "seq 11 · applied · 境目から正常まで 705 ms",
    ),
    (
        "3:37.5",
        Some(43),
        "パネル 3.0.0 を戻した",
        Actor::Swapd,
        Verdict::Back,
        "seq 15 · rolled_back · 20 秒正常の知らせなし",
    ),
    (
        "7:31.5",
        Some(44),
        "監督を 0.2.0 に",
        Actor::Me,
        Verdict::Asked,
        "seq 20 · supervisor_applied · 範囲の外（監督そのもの）",
    ),
    (
        "7:50.5",
        Some(45),
        "監督 0.3.0 を戻した",
        Actor::Swapd,
        Verdict::Back,
        "seq 22 · successor_failed:RuntimeError · 0.2.0 のまま",
    ),
];

/// The line being written in `state` (after the five), and how it stands.
fn writing(state: ShellPartStateV1) -> Option<(Line, Work)> {
    match state {
        ShellPartStateV1::Running => Some((
            (
                "8:02.1",
                None,
                "displayos を 9c41e0 に",
                Actor::Guest,
                Verdict::Auto,
                "試用中 · 正常の知らせを待っています",
            ),
            Work::Running,
        )),
        ShellPartStateV1::Done => Some((
            (
                "8:02.1",
                Some(46),
                "displayos を 9c41e0 に",
                Actor::Guest,
                Verdict::Auto,
                "applied · 範囲の中（6 条件）で自動",
            ),
            Work::Done,
        )),
        ShellPartStateV1::Failed => Some((
            (
                "8:02.1",
                Some(46),
                "displayos 9c41e0 を戻した",
                Actor::Swapd,
                Verdict::Back,
                "rolled_back · 世代 45 に戻した",
            ),
            Work::Failed,
        )),
        _ => None,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + scaled(th, 14);
    let h = (f.body.bottom() - top - scaled(th, 16)) / 6;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

/// The columns: the clock, the generation, what (to the verdict), the
/// verdict.
fn columns(th: &ShellThemeV1, r: ShellRect) -> [i32; 4] {
    let f = diagram::frame(th, r);
    [
        f.body.x + scaled(th, 2),
        f.body.x + scaled(th, 44),
        f.body.x + scaled(th, 74),
        f.body.right() - scaled(th, 50),
    ]
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "変更の台帳", "入れ替えの記録 · 12-08");
    let (chosen, chose_t) = diagram::chosen(look);
    let cols = columns(&th, r);
    let caption = diagram::note(&th, th.ink_dim);
    let cap_y = th.text_top(f.body.y + scaled(&th, 6), 11);
    for (x, words) in cols.iter().zip(["時刻", "世代", "変更と頼み手", "判定"]) {
        let _ = paint::text(surface, *x, cap_y, caption, words, scaled(&th, 80));
    }
    let new = writing(look.state);
    let count = LINES.len() + usize::from(new.is_some());
    let mut tally = [0usize; 3];
    for at in 0..count {
        let (line, work) = if at < LINES.len() {
            (LINES[at], Work::Done)
        } else {
            new.unwrap_or((LINES[0], Work::Waiting))
        };
        let (clock, generation, what, who, verdict, _) = line;
        if work != Work::Running {
            tally[verdict as usize] += 1;
        }
        let row = row_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        // The new line comes in from below once.
        let (dy, s) = if at == LINES.len() && !look.trying {
            let t = look.out(0, SHOW_MS);
            (libm::roundf((1.0 - t) * scaled(&th, 6) as f32) as i32, t)
        } else {
            (0, 1.0)
        };
        let cy = cy + dy;
        let digits = kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink_faint, s)));
        let _ = paint::text(
            surface,
            cols[0],
            th.text_top(cy, 11),
            digits,
            clock,
            cols[1] - cols[0],
        );
        match generation {
            Some(no) => {
                let words = super::super::super::format::text(format_args!("{no}"));
                let _ = paint::text(
                    surface,
                    cols[1],
                    th.text_top(cy, 11),
                    kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink, s))),
                    words.as_str(),
                    cols[2] - cols[1],
                );
            }
            None => {
                let size = scaled(&th, 9) as f32;
                diagram::work_mark(
                    surface,
                    cols[1] as f32 + size / 2.0,
                    cy as f32,
                    size,
                    Work::Running,
                    look,
                    look.ground,
                );
            }
        }
        diagram::glyph(
            surface,
            (cols[2] + scaled(&th, 4)) as f32,
            cy as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            who.color(&th),
            s,
        );
        let ink = if verdict == Verdict::Back {
            th.ink_soft
        } else {
            th.ink
        };
        let _ = diagram::fit(
            surface,
            cols[2] + scaled(&th, 12),
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, ink, s)),
            what,
            cols[3] - cols[2] - scaled(&th, 16),
        );
        let color = match verdict {
            Verdict::Auto => th.ok,
            Verdict::Asked => th.ink_soft,
            Verdict::Back => th.attention,
        };
        let mark = match verdict {
            Verdict::Auto => Some(kit::Mark::Check),
            Verdict::Back => Some(kit::Mark::Cross),
            Verdict::Asked => None,
        };
        let size = scaled(&th, 9) as f32;
        let mut x = cols[3];
        if let Some(which) = mark
            && work != Work::Running
        {
            let drawn = if at == LINES.len() {
                kit::mark_drawn(look)
            } else {
                1.0
            };
            kit::mark(
                surface,
                x as f32,
                cy as f32 - size / 2.0,
                size,
                which,
                drawn,
                kit::faded(look.ground, color, s),
            );
        }
        x += scaled(&th, 12);
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if work == Work::Running {
                        th.ink_faint
                    } else {
                        color
                    },
                    s,
                ),
            ),
            if work == Work::Running {
                "試用中"
            } else {
                verdict.words()
            },
            row.right() - x,
        );
    }
    // The totals.
    let total = super::super::super::format::text(format_args!(
        "{} 件 · 自動 {} · 本人 {} · 戻した {}",
        tally.iter().sum::<usize>(),
        tally[0],
        tally[1],
        tally[2]
    ));
    let last = row_rect(&th, r, 5);
    let ty = last.bottom() + scaled(&th, 8);
    paint::line(
        surface,
        (f.body.x as f32, (last.bottom() + 1) as f32),
        (f.body.right() as f32, (last.bottom() + 1) as f32),
        1.0,
        th.line,
        diagram::line_alpha(&th),
    );
    let _ = diagram::fit(
        surface,
        f.body.x,
        th.text_top(ty, 11),
        diagram::note(&th, th.ink_soft),
        total.as_str(),
        f.body.w,
    );
    let said = |c: Option<usize>| match c {
        Some(c) if c < LINES.len() => LINES[c].5,
        Some(_) => new.map_or("", |(line, _)| line.5),
        None => match look.state {
            ShellPartStateV1::Running => "1 行を書いています。世代は入れ終わってから付きます",
            ShellPartStateV1::Done => "世代 46 として書きました（自動、範囲の中）",
            ShellPartStateV1::Failed => "戻したことを書きました。世代 45 のまま",
            _ => "判定は pkgd と監督のもの。行を選ぶと記録の行が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if look.state == ShellPartStateV1::Failed && chosen.is_none() {
            th.attention
        } else {
            th.ink_faint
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
        SHOW_MS.max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let count = LINES.len() + usize::from(writing(look.state).is_some());
    for at in 0..count {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let count = LINES.len() + usize::from(writing(tried.state).is_some());
    diagram::choose(tried, control, count, now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-ledger",
    group: ShellPartGroupV1::Graphs,
    name: "変更の台帳",
    role: "動いているシステムへの変更を 1 行ずつ、時刻、できた世代、変更、頼み手、判定（自動・本人・戻した）で残す。判定は pkgd と監督から渡されたものを書くだけ。書いている行は輪で、世代は入れ終わってから付く",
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

//! parallel-attempts（並べた試み）: several attempts at the same problem
//! side by side, each a row with its steps (make, test, compare) and what
//! came of it. A step at work turns a ring; a finished step is filled with
//! the color of how it went and carries a mark, so it reads without color;
//! an attempt stopped before it began says why. When all have ended, the
//! one kept is banded. Picking an attempt says where it was made and what
//! it measured.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One attempt: its name, how its steps stand while it runs and once it
/// ended, what came of it, and its details.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Attempt<'a> {
    pub name: &'a str,
    pub running: [Stand; 3],
    pub ended: [Stand; 3],
    pub result: &'a str,
    pub detail: &'a str,
}

const STEPS: [&str; 3] = ["作る", "試験", "比べる"];
const ATTEMPTS: [Attempt<'static>; 3] = [
    Attempt {
        name: "A 接続を待つ",
        running: [Stand::Ok, Stand::Ok, Stand::At],
        ended: [Stand::Ok, Stand::Ok, Stand::Ok],
        result: "CPU 0.01 コア",
        detail: "9c41e0 · CPU 0.9 → 0.01 コア、遅れは誤差の内",
    },
    Attempt {
        name: "B 10 ms ごとに見る",
        running: [Stand::Ok, Stand::At, Stand::Ahead],
        ended: [Stand::Ok, Stand::Ok, Stand::Ok],
        result: "遅れ +10 ms",
        detail: "9c41e1 · CPU 0.05 コア、接続の遅れが 10 ms 増える",
    },
    Attempt {
        name: "C カーネルで待つ",
        running: [Stand::Out, Stand::Ahead, Stand::Ahead],
        ended: [Stand::Out, Stand::Out, Stand::Out],
        result: "範囲の外",
        detail: "カーネルの中の Linux の実装が増える。作らずに止めた",
    },
];
const KEPT: usize = 0;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + scaled(th, 14) + row_h(th) * 3 + scaled(th, 22),
    )
}

/// The columns: where the steps start, how wide each is, where the result
/// starts.
fn columns(th: &ShellThemeV1, r: ShellRect) -> (i32, i32, i32) {
    let x = r.x + scaled(th, 118);
    let w = scaled(th, 46);
    (x, w, x + w * 3 + scaled(th, 10))
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th) + scaled(th, 14)
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("2 つが進行中", th.brand_low, None),
        ShellPartStateV1::Done => t("A を残す", th.ok, Some(kit::Mark::Check)),
        _ => t("3 つの試み", th.ink_soft, None),
    }
}

/// How the steps of attempt `at` stand in `state`.
fn stands(state: ShellPartStateV1, at: usize) -> [Stand; 3] {
    match state {
        ShellPartStateV1::Running => ATTEMPTS[at].running,
        ShellPartStateV1::Done => ATTEMPTS[at].ended,
        _ => [Stand::Ahead; 3],
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = if look.trying {
        ShellPartStateV1::Done
    } else {
        look.state
    };
    let now = tag(&th, state);
    let cy = common::head(
        surface,
        r,
        "accept4 の空回り",
        Some("同じ複製した VM で"),
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let (sx, sw, rx) = columns(&th, r);
    // The names of the steps over their columns.
    let ly = r.y + common::head_h(&th) + scaled(&th, 6);
    for (s, name) in STEPS.iter().enumerate() {
        let _ = common::text_mid(
            surface,
            sx + sw * s as i32,
            th.text_top(ly, 11),
            th.text(11, th.ink_faint),
            name,
            sw,
        );
    }
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    if state == ShellPartStateV1::Done {
        let t = if look.trying {
            1.0
        } else {
            look.out(0, SHOW_MS)
        };
        common::band(
            surface,
            ShellRect {
                x: r.x,
                y: top,
                w: r.w,
                h: rh * 3,
            },
            (KEPT as i32 * rh) as f32,
            rh as f32,
            true,
            th.ok,
            (22.0 * t) as u8,
        );
    }
    for (at, a) in ATTEMPTS.iter().enumerate() {
        let row = ShellRect {
            x: r.x,
            y: top + at as i32 * rh,
            w: r.w,
            h: rh,
        };
        let rcy = row.y + rh / 2;
        if look.trying {
            let (lit, held) = common::touch(look, at as u8);
            let picked = look.value == at as u16 + 1;
            common::row_wash(surface, row, lit.max(if picked { 0.8 } else { 0.0 }), held);
        }
        let out = a.ended[0] == Stand::Out && state != ShellPartStateV1::Idle;
        let ink = if out { th.ink_faint } else { th.ink };
        let _ = common::text_fit(
            surface,
            row.x + scaled(&th, 6),
            th.text_top(rcy, 12),
            th.text(12, ink),
            a.name,
            sx - row.x - scaled(&th, 12),
        );
        // The steps: a short bar each, filled by how it stands, with its
        // mark at its left end.
        for (s, stand) in stands(state, at).iter().enumerate() {
            let x = sx + sw * s as i32 + scaled(&th, 4);
            let w = sw - scaled(&th, 8);
            let bar = ShellRect {
                x: x + scaled(&th, 12),
                y: rcy - 2,
                w: w - scaled(&th, 12),
                h: 4,
            };
            let (fill, color) = match stand {
                Stand::Ok => (1.0, th.ok),
                Stand::Wrong => (1.0, th.attention),
                Stand::At => (0.0, look.live),
                Stand::Ahead | Stand::Out | Stand::Waits => (0.0, th.line),
            };
            let t = if state == ShellPartStateV1::Done && !look.trying && a.running[s] != *stand {
                look.out(45 * at as u64, SHOW_MS)
            } else {
                1.0
            };
            common::bar(surface, bar, fill * t, color, 230);
            common::stand_mark(
                surface,
                (x + scaled(&th, 5)) as f32,
                rcy as f32,
                scaled(&th, 9) as f32,
                *stand,
                look,
                if state == ShellPartStateV1::Done && !look.trying {
                    kit::mark_drawn(look)
                } else {
                    1.0
                },
            );
        }
        // What came of it.
        let (words, ink) = match state {
            ShellPartStateV1::Done => (a.result, if at == KEPT { th.ok } else { th.ink_soft }),
            ShellPartStateV1::Running if out => (a.result, th.ink_faint),
            ShellPartStateV1::Running => ("進行中", th.ink_faint),
            _ => ("—", th.ink_faint),
        };
        let _ = common::text_fit(
            surface,
            rx,
            th.text_top(rcy, 12),
            th.text(12, ink),
            words,
            row.right() - rx - scaled(&th, 4),
        );
    }
    // The line under them: the attempt picked, or the whole.
    let by = r.bottom() - scaled(&th, 9);
    let say = |v: u16| -> &'static str {
        if v > 0 {
            ATTEMPTS[usize::from(v - 1).min(2)].detail
        } else {
            match state {
                ShellPartStateV1::Done => {
                    "A を残した。B は遅れが増え、C は自動で進めてよい範囲の外"
                }
                ShellPartStateV1::Running => "A は比べている。B は試験中。C は範囲の外で止めた",
                _ => "同じ問題に 3 つの試みを並べて試す",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::swap_words(
        surface,
        ShellRect {
            x: r.x,
            y: by - scaled(&th, 9),
            w: r.w,
            h: scaled(&th, 18),
        },
        r.x + scaled(&th, 6),
        th.text_top(by, 11),
        common::was(look).map(say),
        say(value),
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
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within((SHOW_MS + 90).max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let top = rows_y(th, r);
    for at in 0..3 {
        out.push(ShellRect {
            x: r.x,
            y: top + at * row_h(th),
            w: r.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "parallel-attempts",
    group: ShellPartGroupV1::Decisions,
    name: "並べた試み",
    role: "同じ問題への試みを行に並べ、作る・試験・比べるの段がどう進んだかと結果を示す。進行中の段は輪が回り、終わった段は印と色で示す。範囲の外で止めた試みは理由を出す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + 90 + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

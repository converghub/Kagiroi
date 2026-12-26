//! petri-net（並行の図）: two lanes working side by side and the one
//! resource they share, as places (circles that hold tokens) and moves
//! (bars) between them. Lane A measures and takes the measuring window
//! while it does; lane B builds, and may only start while the window is
//! free. A move that can fire is outlined; one that must
//! wait says so. Firing a move carries its tokens along the arcs to the
//! places after it.
// PARTS.md: 読み替え: レーンと共有の資源（計測の枠）の取り合いを、場所と移り変わりの網で見せる

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The places: name, (column, row) — row 0 lane A, 1 the shared window, 2
/// lane B.
const PLACES: [(&str, (u8, u8)); 7] = [
    ("測る前", (0, 0)),
    ("測っている", (2, 0)),
    ("測った", (4, 0)),
    ("枠が空き", (2, 1)),
    ("ビルド前", (0, 2)),
    ("ビルド中", (2, 2)),
    ("済んだ", (4, 2)),
];
const FREE: usize = 3;
/// The moves: name, column, row, the places they take from, the places
/// they give to, and the places they only need (read, not taken).
const MOVES: [(&str, u8, u8, &[usize], &[usize], &[usize]); 4] = [
    ("枠を取る", 1, 0, &[0, FREE], &[1], &[]),
    ("枠を返す", 3, 0, &[1], &[2, FREE], &[]),
    ("始める", 1, 2, &[4], &[5], &[FREE]),
    ("終える", 3, 2, &[5], &[6], &[]),
];
/// The moves in the order the record fired them.
const FIRED: [usize; 4] = [0, 1, 2, 3];
const START: [u8; 7] = [1, 0, 0, 1, 1, 0, 0];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 150))
}

fn center(th: &ShellThemeV1, r: ShellRect, (col, row): (u8, u8)) -> (f32, f32) {
    let x0 = r.x + scaled(th, 40);
    let step = (r.w - scaled(th, 80)) / 4;
    let y0 = r.y + common::head_h(th) + scaled(th, 22);
    let row_step = scaled(th, 32);
    (
        (x0 + step * i32::from(col)) as f32,
        (y0 + row_step * i32::from(row)) as f32,
    )
}

/// The tokens after `fired` moves.
fn marking(fired: usize) -> [u8; 7] {
    let mut m = START;
    for f in FIRED.iter().take(fired) {
        let (_, _, _, from, to, _) = MOVES[*f];
        for p in from {
            m[*p] -= 1;
        }
        for p in to {
            m[*p] += 1;
        }
    }
    m
}

fn enabled(m: &[u8; 7], mv: usize) -> bool {
    let (_, _, _, from, _, need) = MOVES[mv];
    from.iter().chain(need.iter()).all(|p| m[*p] > 0)
}

/// How many moves have fired in `look`, and since when the last one.
fn fired(look: &PartLook) -> (usize, u64) {
    if look.trying {
        let since = if look.clock_ms == 0 {
            REST
        } else {
            look.value_since_ms
        };
        return (usize::from(look.value).min(FIRED.len()), since);
    }
    let since = if look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Running => (1, since),
        ShellPartStateV1::Done => (4, since),
        _ => (0, REST),
    }
}

fn step_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    let words = if usize::from(look.value) >= FIRED.len() {
        "初めから"
    } else {
        "次の移り"
    };
    // At the top right, where the head's note stands when not tried.
    common::button_at(th, r.right(), r.y, words)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let _ = common::head(
        surface,
        r,
        "計測の枠の取り合い",
        (!look.trying).then_some("A: 測る担当 · B: ビルドする担当"),
        0,
    );
    let (n, since) = fired(look);
    let m = marking(n);
    let t = if since == REST {
        1.0
    } else {
        super::super::super::motion::ease_out(super::super::motion::progress(since, SHOW_MS))
    };
    let radius = scaled(&th, 9) as f32;
    let (lc, la) = common::rest_line(&th);
    let last = n.checked_sub(1).map(|k| FIRED[k]);
    // The arcs: from each place a move takes from, to the move, and on to
    // the places it gives to; a read arc is dashed both ways.
    for (mv, (_, col, row, from, to, need)) in MOVES.iter().enumerate() {
        let mc = center(&th, r, (*col, *row));
        let lit = last == Some(mv);
        let color = if lit { look.live } else { lc };
        let alpha = if lit { 220 } else { la.saturating_mul(2) };
        for p in from.iter() {
            let pc = center(&th, r, PLACES[*p].1);
            let (a, b) = clip(pc, mc, radius, scaled(&th, 3) as f32);
            paint::line(surface, a, b, 1.2, color, alpha);
            common::arrow_head(
                surface,
                b,
                (b.0 - a.0, b.1 - a.1),
                scaled(&th, 4) as f32,
                color,
                alpha,
            );
        }
        for p in to.iter() {
            let pc = center(&th, r, PLACES[*p].1);
            let (a, b) = clip(mc, pc, scaled(&th, 3) as f32, radius);
            paint::line(surface, a, b, 1.2, color, alpha);
            common::arrow_head(
                surface,
                b,
                (b.0 - a.0, b.1 - a.1),
                scaled(&th, 4) as f32,
                color,
                alpha,
            );
        }
        for p in need.iter() {
            let pc = center(&th, r, PLACES[*p].1);
            let (a, b) = clip(pc, mc, radius, scaled(&th, 3) as f32);
            let len = libm::sqrtf((b.0 - a.0) * (b.0 - a.0) + (b.1 - a.1) * (b.1 - a.1));
            let dashes = (len / 6.0) as i32;
            for k in (0..dashes).step_by(2) {
                let (u, v) = (k as f32 / dashes as f32, (k + 1) as f32 / dashes as f32);
                paint::line(
                    surface,
                    (a.0 + (b.0 - a.0) * u, a.1 + (b.1 - a.1) * u),
                    (a.0 + (b.0 - a.0) * v, a.1 + (b.1 - a.1) * v),
                    1.2,
                    lc,
                    la.saturating_mul(3),
                );
            }
        }
    }
    // The moves: a bar, outlined when it can fire, with its name.
    for (mv, (name, col, row, _, _, _)) in MOVES.iter().enumerate() {
        let (cx, cy) = center(&th, r, (*col, *row));
        let can = enabled(&m, mv);
        let bar = ShellRect {
            x: cx as i32 - scaled(&th, 3),
            y: cy as i32 - scaled(&th, 10),
            w: scaled(&th, 6),
            h: scaled(&th, 20),
        };
        let lit = last == Some(mv);
        let color = if lit {
            look.live
        } else if can {
            th.ink
        } else {
            th.ink_faint
        };
        paint::fill_rect(
            surface,
            bar,
            kit::faded(look.ground, color, if can || lit { 1.0 } else { 0.5 }),
        );
        let label_y = if *row == 0 {
            bar.y - scaled(&th, 7)
        } else {
            bar.bottom() + scaled(&th, 7)
        };
        let style = th.text(11, if can { th.ink } else { th.ink_faint });
        let w = paint::measure(name, style);
        let _ = paint::text(
            surface,
            cx as i32 - w / 2,
            th.text_top(label_y, 11),
            style,
            name,
            w + 1,
        );
        // The move that must wait for the window says so.
        if mv == 2 && !can && m[4] > 0 {
            common::stand_mark(
                surface,
                cx + scaled(&th, 12) as f32,
                cy,
                scaled(&th, 9) as f32,
                Stand::Waits,
                look,
                1.0,
            );
        }
    }
    // The places, with their tokens; the tokens of the last move come
    // along its arcs.
    for (p, (name, at)) in PLACES.iter().enumerate() {
        let (cx, cy) = center(&th, r, *at);
        paint::fill_circle(surface, cx, cy, radius, th.card, 255);
        paint::ring(surface, cx, cy, radius - 0.5, 1.2, th.ink_faint, 220);
        let style = th.text(11, if m[p] > 0 { th.ink } else { th.ink_soft });
        let w = paint::measure(name, style);
        let (lx, ly) = if p == FREE {
            (
                cx as i32 - w / 2,
                cy as i32 + radius as i32 + scaled(&th, 7),
            )
        } else if at.1 == 0 {
            (
                cx as i32 - w / 2,
                cy as i32 - radius as i32 - scaled(&th, 7),
            )
        } else {
            (
                cx as i32 - w / 2,
                cy as i32 + radius as i32 + scaled(&th, 7),
            )
        };
        let _ = paint::text(surface, lx, th.text_top(ly, 11), style, name, w + 1);
        let arriving = last.is_some_and(|mv| MOVES[mv].4.contains(&p)) && t < 1.0;
        if m[p] > 0 && !arriving {
            common::dot(surface, cx, cy, scaled(&th, 4) as f32, look.live, 1.0);
        }
    }
    if let Some(mv) = last.filter(|_| t < 1.0) {
        let (_, col, row, _, to, _) = MOVES[mv];
        let mc = center(&th, r, (col, row));
        for p in to {
            let pc = center(&th, r, PLACES[*p].1);
            let x = mc.0 + (pc.0 - mc.0) * t;
            let y = mc.1 + (pc.1 - mc.1) * t;
            common::dot(surface, x, y, scaled(&th, 4) as f32, look.live, 1.0);
        }
    }
    let says = match n {
        0 => "A が枠を取ると、B は空くまで始められない",
        1 => "A が測っている。B は枠が空くのを待つ",
        2 => "A が枠を返した。B が始められる",
        3 => "B がビルドしている。枠は空いたまま",
        _ => "どちらも済んだ。計測とビルドは重ならなかった",
    };
    let right = r.right();
    common::foot(
        surface,
        r,
        r.x,
        right,
        None,
        says,
        th.text(11, th.ink_soft),
        1.0,
        look.ground,
    );
    if look.trying {
        let words = if usize::from(look.value) >= FIRED.len() {
            "初めから"
        } else {
            "次の移り"
        };
        common::button(
            surface,
            step_rect(&th, r, look),
            look,
            0,
            words,
            ButtonLevel::Normal,
        );
    } else if look.state == ShellPartStateV1::Hover {
        let (cx, cy) = center(&th, r, (1, 0));
        let lit = look.out(0, TOUCH_MS);
        paint::stroke_round_rect(
            surface,
            ShellRect {
                x: cx as i32 - scaled(&th, 8),
                y: cy as i32 - scaled(&th, 13),
                w: scaled(&th, 16),
                h: scaled(&th, 26),
            },
            scaled(&th, 3),
            th.ink_faint,
            (255.0 * lit) as u8,
        );
    }
}

/// The line from `a` to `b` without the parts inside the circles or bars
/// round them (`ra` and `rb` across).
fn clip(a: (f32, f32), b: (f32, f32), ra: f32, rb: f32) -> ((f32, f32), (f32, f32)) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = libm::sqrtf(dx * dx + dy * dy).max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    (
        (a.0 + ux * ra, a.1 + uy * ra),
        (b.0 - ux * rb, b.1 - uy * rb),
    )
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Done => look.within(SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(step_rect(th, r, look));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let next = if usize::from(tried.value) >= FIRED.len() {
        0
    } else {
        tried.value + 1
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "petri-net",
    group: ShellPartGroupV1::Decisions,
    name: "並行の図",
    role: "並行の作業場（レーン）が共有の資源（計測の枠）を取り合う様子を、場所（丸と印）と移り（棒）で見せる。移れる棒は濃く、待つ棒は待ちの印。移ると印が線に沿って次の場所へ運ばれる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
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

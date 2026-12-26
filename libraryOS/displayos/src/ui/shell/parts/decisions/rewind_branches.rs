//! rewind-branches（戻りの枝）: the generations the system went through
//! as a small tree: going back to an earlier generation and going on from
//! it starts a branch, and the numbers only grow. The generations on the
//! way to the one in effect are solid; those of the branch left behind are
//! faint. Picking a generation moves the mark of the one in effect there
//! and the line under the tree says what was done; nothing restarts.
//!
//! Read with agent-checkpoints (the generations as a list) of the runs
//! group: this is the same history when it has branched.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One generation: its number, what made it, the one it came from, and
/// where it is drawn (column, row).
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Generation<'a> {
    pub no: u16,
    pub what: &'a str,
    pub parent: Option<usize>,
    pub at: (u8, u8),
}

/// Gone back from 43 to 41, then on to 44 and 45: two branches from 41.
const GENS: [Generation<'static>; 6] = [
    Generation {
        no: 40,
        what: "chromium を入れた",
        parent: None,
        at: (0, 0),
    },
    Generation {
        no: 41,
        what: "claude-code を更新した",
        parent: Some(0),
        at: (1, 0),
    },
    Generation {
        no: 42,
        what: "displayos を 9c41e0 に替えた",
        parent: Some(1),
        at: (2, 0),
    },
    Generation {
        no: 43,
        what: "ripgrep を入れた",
        parent: Some(2),
        at: (3, 0),
    },
    Generation {
        no: 44,
        what: "41 に戻してから displayos を 9c41e1 に替えた",
        parent: Some(1),
        at: (2, 1),
    },
    Generation {
        no: 45,
        what: "ripgrep を入れ直した",
        parent: Some(4),
        at: (3, 1),
    },
];
const NOW: usize = 5;
/// Where the state cells go back to.
const BACK_TO: usize = 2;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 118))
}

/// The middle of generation `at`'s node in `r`.
fn place(th: &ShellThemeV1, r: ShellRect, at: usize) -> (f32, f32) {
    let (col, row) = GENS[at].at;
    let x0 = r.x + scaled(th, 26);
    let step = scaled(th, 70);
    let y0 = r.y + common::head_h(th) + scaled(th, 14);
    let row_step = scaled(th, 34);
    (
        (x0 + step * i32::from(col)) as f32,
        (y0 + row_step * i32::from(row)) as f32,
    )
}

fn radius(th: &ShellThemeV1) -> f32 {
    scaled(th, 10) as f32
}

/// True when `at` leads to `current`: it is on the way to the one in effect.
fn on_way(at: usize, current: usize) -> bool {
    let mut g = Some(current);
    while let Some(i) = g {
        if i == at {
            return true;
        }
        g = GENS[i].parent;
    }
    false
}

/// The generation in effect in the sample, and the one before the last
/// pick.
fn current(look: &PartLook) -> usize {
    if look.trying {
        if look.value == 0 {
            NOW
        } else {
            usize::from(look.value - 1).min(GENS.len() - 1)
        }
    } else if matches!(
        look.state,
        ShellPartStateV1::Running | ShellPartStateV1::Done
    ) {
        BACK_TO
    } else {
        NOW
    }
}

fn previous(look: &PartLook) -> usize {
    if look.trying {
        common::was(look).map_or(current(look), |w| {
            if w == 0 {
                NOW
            } else {
                usize::from(w - 1).min(GENS.len() - 1)
            }
        })
    } else if matches!(
        look.state,
        ShellPartStateV1::Running | ShellPartStateV1::Done
    ) {
        NOW
    } else {
        current(look)
    }
}

/// How far the mark of the one in effect has gone from the previous one.
fn travel(look: &PartLook) -> f32 {
    if look.trying {
        look.value_out(SHOW_MS)
    } else {
        match look.state {
            ShellPartStateV1::Running => look.out(0, SHOW_MS),
            _ => 1.0,
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let disabled = look.state == ShellPartStateV1::Disabled;
    let _ = common::head(
        surface,
        r,
        "世代の枝",
        Some(if disabled {
            "入れ替えの間は戻せません"
        } else {
            "番号は増え続ける"
        }),
        if look.state == ShellPartStateV1::Running {
            scaled(&th, 14)
        } else {
            0
        },
    );
    let cur = current(look);
    let rad = radius(&th);
    let (lc, la) = common::rest_line(&th);
    // The lines from each generation to the one it came from.
    for (at, g) in GENS.iter().enumerate() {
        let Some(parent) = g.parent else {
            continue;
        };
        let (a, b) = (place(&th, r, parent), place(&th, r, at));
        let strength = if on_way(at, cur) { 1.0 } else { 0.45 };
        let alpha = (f32::from(la) * strength) as u8;
        if libm::fabsf(a.1 - b.1) < 0.5 {
            paint::line(surface, (a.0 + rad, a.1), (b.0 - rad, b.1), 1.3, lc, alpha);
        } else {
            // Down from under the parent, then across to the child.
            common::path(
                surface,
                &[(a.0, a.1 + rad), (a.0, b.1), (b.0 - rad, b.1)],
                1.0,
                1.3,
                lc,
                alpha,
            );
        }
    }
    // The nodes.
    for (at, g) in GENS.iter().enumerate() {
        let (cx, cy) = place(&th, r, at);
        let way = on_way(at, cur);
        let strength = if disabled {
            0.5
        } else if way {
            1.0
        } else {
            0.45
        };
        let (lit, held) = if look.trying {
            common::touch(look, at as u8)
        } else if look.state == ShellPartStateV1::Hover && at == BACK_TO {
            (look.out(0, TOUCH_MS), false)
        } else {
            (0.0, false)
        };
        paint::fill_circle(surface, cx, cy, rad, th.card, 255);
        if lit > 0.0 {
            paint::fill_circle(
                surface,
                cx,
                cy,
                rad,
                th.line,
                ((if held { 30.0 } else { 18.0 }) * lit) as u8,
            );
        }
        let edge = kit::faded(look.ground, th.ink_faint, strength);
        paint::ring(surface, cx, cy, rad - 0.5, 1.0, edge, 200);
        let no = super::super::super::format::text(format_args!("{}", g.no));
        let style = common::mono(
            &th,
            11,
            kit::faded(
                look.ground,
                if way { th.ink } else { th.ink_soft },
                strength,
            ),
        );
        let w = paint::measure(no.as_str(), style);
        let _ = paint::text(
            surface,
            cx as i32 - w / 2,
            th.text_top(cy as i32, 11),
            style,
            no.as_str(),
            w + 1,
        );
    }
    // The mark of the one in effect: a ring round its node, going from the
    // previous one along a straight line.
    let (from, to) = (place(&th, r, previous(look)), place(&th, r, cur));
    let t = travel(look);
    let (mx, my) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
    let color = if disabled { th.ink_faint } else { look.live };
    paint::ring(surface, mx, my, rad + 3.0, 2.0, color, 230);
    let label = "今";
    let ls = th.text(
        11,
        kit::faded(look.ground, color, if disabled { 0.6 } else { 1.0 }),
    );
    let _ = paint::text(
        surface,
        mx as i32 + rad as i32 + scaled(&th, 5),
        th.text_top(my as i32 - rad as i32 - scaled(&th, 2), 11),
        ls,
        label,
        scaled(&th, 16),
    );
    // While going back, a ring turns in the head.
    if look.state == ShellPartStateV1::Running && !look.trying {
        let size = scaled(&th, 11) as f32;
        common::stand_mark(
            surface,
            r.right() as f32 - size / 2.0 - 1.0,
            (r.y + scaled(&th, 8)) as f32,
            size,
            Stand::At,
            look,
            1.0,
        );
    }
    // The branch left behind.
    let side_x = place(&th, r, 3).0 as i32 + rad as i32 + scaled(&th, 10);
    let left_row = if GENS[cur].at.1 == 1 { 0 } else { 1 };
    if cur > 1 {
        let y = place(&th, r, if left_row == 0 { 3 } else { 5 }).1 as i32;
        let _ = common::text_fit(
            surface,
            side_x,
            th.text_top(y, 11),
            th.text(11, th.ink_faint),
            "使っていない枝",
            r.right() - side_x,
        );
    }
    // What the one in effect is, or what was done.
    let ly = r.bottom() - scaled(&th, 9);
    let say = |at: usize, done: bool| {
        if done {
            super::super::super::format::text(format_args!(
                "世代 {} にしました。再起動はしていません",
                GENS[at].no
            ))
        } else {
            super::super::super::format::text(format_args!(
                "世代 {} · {}",
                GENS[at].no, GENS[at].what
            ))
        }
    };
    let done = look.state == ShellPartStateV1::Done || (look.trying && look.value != 0);
    let new = say(cur, done);
    let old = if look.trying {
        common::was(look).map(|_| say(previous(look), look.was != 0))
    } else {
        look.from
            .filter(|_| look.state == ShellPartStateV1::Done)
            .map(|_| say(cur, false))
    };
    let t = if look.trying {
        look.value_out(MOVE_MS)
    } else {
        look.out(0, MOVE_MS)
    };
    if done && !look.trying {
        let size = scaled(&th, 11) as f32;
        common::stand_mark(
            surface,
            r.x as f32 + size / 2.0,
            ly as f32,
            size,
            Stand::Ok,
            look,
            kit::mark_drawn(look),
        );
    }
    let x = if done && !look.trying {
        r.x + scaled(&th, 16)
    } else {
        r.x
    };
    common::swap_words(
        surface,
        ShellRect {
            x,
            y: ly - scaled(&th, 9),
            w: r.right() - x,
            h: scaled(&th, 18),
        },
        x,
        th.text_top(ly, 12),
        old.as_ref().map(|o| o.as_str()),
        new.as_str(),
        th.text(12, th.ink_soft),
        t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let rad = radius(th) as i32 + scaled(th, 4);
    for at in 0..GENS.len() {
        let (cx, cy) = place(th, r, at);
        out.push(ShellRect {
            x: cx as i32 - rad,
            y: cy as i32 - rad,
            w: rad * 2,
            h: rad * 2,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let to = usize::from(control).min(GENS.len() - 1);
    let now = if tried.value == 0 {
        NOW
    } else {
        usize::from(tried.value - 1)
    };
    if to == now {
        return None;
    }
    Some(tried.valued(to as u16 + 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "rewind-branches",
    group: ShellPartGroupV1::Decisions,
    name: "戻りの枝",
    role: "世代を戻してから進めたときの枝分かれを小さな木で示す。今の世代までの道は濃く、置いてきた枝は淡い。選ぶと今の印がその世代へ移り、再起動せずに戻す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

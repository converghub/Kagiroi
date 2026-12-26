//! decision-loop（判断の繰り返し）: a way proposed, checked and decided on,
//! round and round until it is put in. On the left the loop itself, a dot
//! going round it to the step the record is at; on the right each round
//! with what was proposed, what the check found and what was decided. The
//! dot moves along the loop when the record moves on; the step at work
//! turns a ring, and the last decision carries a mark.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const STEPS: [&str; 3] = ["案", "確かめる", "決める"];
/// The rounds of the record: what was proposed, found, decided.
const ROUNDS: [[&str; 3]; 2] = [
    ["10 ms ごと", "遅れ +10 ms", "やり直す"],
    ["接続を待つ", "CPU 0.01 コア", "入れる"],
];
const EVENTS: usize = 6;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 116))
}

/// The loop's middle and radius.
fn circle(th: &ShellThemeV1, r: ShellRect) -> ((f32, f32), f32) {
    let radius = scaled(th, 28) as f32;
    (
        (
            r.x as f32 + scaled(th, 56) as f32,
            (r.y + common::head_h(th)) as f32 + radius + scaled(th, 6) as f32,
        ),
        radius,
    )
}

/// The angle of event `e` on the loop, in turns from the top, going on
/// round (not wrapped).
fn turns(e: f32) -> f32 {
    e / 3.0
}

fn point(c: (f32, f32), radius: f32, turn: f32) -> (f32, f32) {
    let a = turn * core::f32::consts::TAU;
    (c.0 + libm::sinf(a) * radius, c.1 - libm::cosf(a) * radius)
}

/// The event the record is at in `look`, the one before, and how far the
/// dot has gone between them.
fn at(look: &PartLook) -> (usize, usize, f32) {
    if look.trying {
        let e = usize::from(look.value).min(EVENTS - 1);
        let before = common::was(look).map_or(e, |w| usize::from(w).min(EVENTS - 1));
        return (e, before, look.value_out(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Running => (4, 3, look.out(0, SHOW_MS)),
        ShellPartStateV1::Done => (5, 4, look.out(0, SHOW_MS)),
        _ => (0, 0, 1.0),
    }
}

fn step_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    let words = if usize::from(look.value) + 1 >= EVENTS {
        "初めから"
    } else {
        "次へ"
    };
    common::button_at(th, r.right(), r.bottom() - common::button_h(th), words)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let (e, before, t) = at(look);
    let round = e / 3;
    let note = super::super::super::format::text(format_args!("{} 回目", round + 1));
    let _ = common::head(
        surface,
        r,
        "accept4 の直し方を決める",
        Some(note.as_str()),
        0,
    );
    let (c, radius) = circle(&th, r);
    let (lc, la) = common::rest_line(&th);
    // The loop: three arcs between the steps, each with its arrow.
    for s in 0..3 {
        let from = turns(s as f32) + 0.06;
        let to = turns(s as f32 + 1.0) - 0.06;
        let n = 10;
        let mut last = point(c, radius, from);
        for k in 1..=n {
            let p = point(c, radius, from + (to - from) * k as f32 / n as f32);
            paint::line(surface, last, p, 1.2, lc, la);
            last = p;
        }
        let before_tip = point(c, radius, to - 0.02);
        common::arrow_head(
            surface,
            last,
            (last.0 - before_tip.0, last.1 - before_tip.1),
            scaled(&th, 5) as f32,
            lc,
            la.saturating_mul(2),
        );
    }
    // The steps round the loop, their names outside it.
    let size = scaled(&th, 10) as f32;
    let stage = e % 3;
    for (s, name) in STEPS.iter().enumerate() {
        let p = point(c, radius, turns(s as f32));
        let stand = if s != stage {
            Stand::Ahead
        } else if !look.trying && look.state == ShellPartStateV1::Running {
            Stand::At
        } else if e == EVENTS - 1 {
            Stand::Ok
        } else {
            Stand::Ahead
        };
        paint::fill_circle(surface, p.0, p.1, size * 0.7, look.ground, 255);
        common::stand_mark(surface, p.0, p.1, size, stand, look, kit::mark_drawn(look));
        let style = th.text(11, if s == stage { th.ink } else { th.ink_faint });
        let w = paint::measure(name, style);
        // The top step's name beside it, the others' under them.
        let (x, y) = match s {
            0 => (p.0 as i32 + scaled(&th, 9), p.1 as i32 - scaled(&th, 2)),
            _ => (p.0 as i32 - w / 2, p.1 as i32 + scaled(&th, 13)),
        };
        let _ = paint::text(surface, x, th.text_top(y, 11), style, name, w + 1);
    }
    // The dot going round to where the record is.
    let from = before as f32;
    let to = e as f32;
    let now = if to >= from {
        from + (to - from) * t
    } else {
        to
    };
    let p = point(c, radius, turns(now));
    if e != EVENTS - 1 || t < 1.0 {
        paint::fill_circle(surface, p.0, p.1, scaled(&th, 4) as f32, look.live, 255);
    }
    // The rounds: what each step came to, once the record has it.
    let x0 = r.x + scaled(&th, 128);
    let col = (r.right() - x0 - scaled(&th, 40)) / 3;
    let head_y = r.y + common::head_h(&th) + scaled(&th, 6);
    for (s, name) in STEPS.iter().enumerate() {
        let _ = common::text_fit(
            surface,
            x0 + scaled(&th, 40) + col * s as i32,
            th.text_top(head_y, 11),
            th.text(11, th.ink_faint),
            name,
            col - scaled(&th, 4),
        );
    }
    for (k, row) in ROUNDS.iter().enumerate() {
        let y = head_y + scaled(&th, 20) + k as i32 * scaled(&th, 20);
        let label = super::super::super::format::text(format_args!("{} 回目", k + 1));
        let _ = paint::text(
            surface,
            x0,
            th.text_top(y, 11),
            th.text(11, th.ink_faint),
            label.as_str(),
            scaled(&th, 38),
        );
        for (s, words) in row.iter().enumerate() {
            let event = k * 3 + s;
            if event > e {
                continue;
            }
            let strength =
                if event == e && e != before && look.clock_ms != 0 && look.since_ms != REST
                    || (look.trying && event == e && common::was(look).is_some())
                {
                    t
                } else {
                    1.0
                };
            let ink = if event == 5 {
                th.ok
            } else if k == 0 {
                th.ink_soft
            } else {
                th.ink
            };
            let _ = common::text_fit(
                surface,
                x0 + scaled(&th, 40) + col * s as i32,
                th.text_top(y, 12),
                th.text(12, kit::faded(look.ground, ink, strength)),
                words,
                col - scaled(&th, 4),
            );
        }
    }
    if look.trying {
        let b = step_rect(&th, r, look);
        let words = if usize::from(look.value) + 1 >= EVENTS {
            "初めから"
        } else {
            "次へ"
        };
        common::button(surface, b, look, 0, words, ButtonLevel::Normal);
    } else {
        let says = match look.state {
            ShellPartStateV1::Running => "2 回目の案を複製した VM で確かめている",
            ShellPartStateV1::Done => "2 回目で決めた。入れる",
            _ => "1 回目: 案を出した",
        };
        common::foot(
            surface,
            r,
            x0,
            r.right(),
            None,
            says,
            th.text(11, th.ink_soft),
            1.0,
            look.ground,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(kit::MARK_MS).max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(step_rect(th, r, look));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let next = if usize::from(tried.value) + 1 >= EVENTS {
        0
    } else {
        tried.value + 1
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-loop",
    group: ShellPartGroupV1::Decisions,
    name: "判断の繰り返し",
    role: "案・確かめる・決めるの輪を、入れるまで回る様子で示す。記録が進むと点が輪の上を次の段へ進み、右の表にその回の案・確かめた結果・決めたことが入る。作業中の段は輪が回る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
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

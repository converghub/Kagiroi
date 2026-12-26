//! agent-queue（作業の待ち行列）: the work waiting its turn, in order, with
//! who does it and how long it is thought to take. The first in line is
//! next. Pressing another row puts it first: every row goes to its new
//! place, sliding, and the numbers follow. Pressing the first starts it:
//! it rises out of the line, the rest move up and the count rolls down.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, dot, row_wash, text_fit, touch};

/// One piece of work waiting.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Waiting<'a> {
    pub what: &'a str,
    pub who: Who,
    pub note: &'a str,
    /// How long it is thought to take, in minutes.
    pub minutes: u32,
}

const WAITING: [Waiting<'static>; 4] = [
    Waiting {
        what: "TLB の全消去を減らす候補を比べる",
        who: Who::Host,
        note: "複製した VM で 10 回ずつ",
        minutes: 40,
    },
    Waiting {
        what: "sendfile を Linux 互換に足す",
        who: Who::Host,
        note: "止まっている python3 がある",
        minutes: 25,
    },
    Waiting {
        what: "fork のページの複製で比較を省く",
        who: Who::Host,
        note: "カーネル · 再起動が要る",
        minutes: 50,
    },
    Waiting {
        what: "古い世代を片付ける（3 つ残す）",
        who: Who::System,
        note: "置き場の 2.1 GiB が空く",
        minutes: 1,
    },
];

/// The order as it starts: the rows in their order, none started.
const FIRST_ORDER: u16 = 0b11_10_01_00;
const GONE_SHIFT: u16 = 8;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 410),
        scaled(th, 40) + row_h(th) * WAITING.len() as i32 + scaled(th, 24),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

/// The rows waiting in `value`'s order, by which piece of work each is.
fn order(value: u16) -> ([usize; 4], usize) {
    let mut out = [0; 4];
    let mut n = 0;
    for place in 0..4 {
        let item = usize::from(value >> (place * 2) & 0b11);
        if value >> (GONE_SHIFT + item as u16) & 1 == 0 {
            out[n] = item;
            n += 1;
        }
    }
    (out, n)
}

fn place_of(value: u16, item: usize) -> Option<usize> {
    let (rows, n) = order(value);
    rows[..n].iter().position(|at| *at == item)
}

/// The order now and before in `look`, and how long ago it changed.
fn orders(look: &PartLook) -> (u16, u16, u64) {
    if look.trying {
        if look.value_since_ms == REST {
            return (FIRST_ORDER, FIRST_ORDER, REST);
        }
        return (look.value, look.was, look.value_since_ms);
    }
    let since = if look.at_rest_now() || look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Running => (FIRST_ORDER | 1 << GONE_SHIFT, FIRST_ORDER, since),
        ShellPartStateV1::Done => (
            FIRST_ORDER | 0xF << GONE_SHIFT,
            FIRST_ORDER | 0x7 << GONE_SHIFT,
            since,
        ),
        _ => (FIRST_ORDER, FIRST_ORDER, REST),
    }
}

/// Where a row of work stands, in rows from the top: it slides to its new
/// place and settles there. Words are drawn on whole pixels, so a row that
/// went past its place and back would step a pixel to and fro.
fn row_at(from: usize, to: usize, since: u64) -> f32 {
    if since == REST || from == to {
        return to as f32;
    }
    let t = ease_out(super::super::motion::progress(since, MOVE_MS));
    from as f32 + (to as f32 - from as f32) * t
}

fn settled(from: usize, to: usize, since: u64) -> bool {
    since == REST || from == to || since >= MOVE_MS
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let (now, was, since) = orders(look);
    let (rows, n) = order(now);
    let (_, was_n) = order(was);
    // The head: how many wait, and how long they are thought to take.
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "作業の待ち行列",
        r.w / 2,
    );
    let minutes: u32 = rows[..n].iter().map(|at| WAITING[*at].minutes).sum();
    let left = format::text(format_args!(
        "件 · 見込み {} 時間 {} 分",
        minutes / 60,
        minutes % 60
    ));
    let left = if minutes < 60 {
        format::text(format_args!("件 · 見込み {minutes} 分"))
    } else {
        left
    };
    let words_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        left.as_str(),
        r.w / 2,
    );
    let digits = kit::digits(th.text(12, th.ink));
    let (old, new) = (
        format::text(format_args!("{was_n}")),
        format::text(format_args!("{n}")),
    );
    let rolling = (since != REST && was_n != n && look.clock_ms != 0).then_some(since);
    kit::ticker(
        surface,
        r.right() - pad - words_w - scaled(&th, 4),
        th.text_top(head_cy, 12),
        digits,
        old.as_str(),
        new.as_str(),
        2,
        rolling,
        TICKER_MS,
    );
    let top = r.y + scaled(&th, 40);
    let rh = row_h(&th);
    if n == 0 {
        let strength = if since == REST {
            1.0
        } else {
            look.out(SHOW_MS, SHOW_MS)
        };
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(top + rh / 2, 12),
            th.text(12, kit::faded(look.ground, th.ink_soft, strength)),
            "待っている作業はありません",
            r.w - pad * 2,
        );
    }
    // The rows: each from its place before to its place now.
    for item in 0..WAITING.len() {
        let before = place_of(was, item);
        let after = place_of(now, item);
        let (pos, strength, lift) = match (before, after) {
            (_, Some(to)) => (row_at(before.unwrap_or(to), to, since), 1.0, 0.0),
            (Some(from), None) if since != REST => {
                // Started: it rises out of the line and fades.
                let t = ease_out(super::super::motion::progress(since, SHOW_MS));
                (from as f32, 1.0 - t, 8.0 * t)
            }
            _ => continue,
        };
        if strength <= 0.0 {
            continue;
        }
        let work = &WAITING[item];
        let y = top + libm::roundf(pos * rh as f32 - lift) as i32;
        let cy = y + rh / 2;
        let control = after.map(|a| a as u8);
        let (lit, held) = match control {
            Some(c) if !disabled => touch(look, c),
            _ => (0.0, false),
        };
        row_wash(
            surface,
            ShellRect {
                x: r.x + pad / 2,
                y: y + 1,
                w: r.w - pad,
                h: rh - 2,
            },
            lit,
            held,
        );
        let fade = |c| kit::faded(look.ground, c, strength);
        // Its number: it follows the row to its place.
        let number = format::text(format_args!(
            "{}",
            after.map_or(before.unwrap_or(0), |a| a) + 1
        ));
        let first = after == Some(0);
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(cy, 12),
            kit::digits(th.text(
                12,
                fade(if first && !disabled {
                    look.live
                } else {
                    th.ink_faint
                }),
            )),
            number.as_str(),
            scaled(&th, 16),
        );
        let x = r.x + pad + scaled(&th, 22);
        let _ = text_fit(
            surface,
            x,
            y + scaled(&th, 4),
            th.text(12, fade(if disabled { th.ink_dim } else { th.ink })),
            work.what,
            r.w - pad * 2 - scaled(&th, 100),
        );
        dot(
            surface,
            x as f32 + 2.5,
            (y + scaled(&th, 26)) as f32,
            2.5,
            work.who.color(&th),
            strength,
        );
        let sub = format::text(format_args!("{} · {}", work.who.short(), work.note));
        let _ = text_fit(
            surface,
            x + scaled(&th, 9),
            y + scaled(&th, 20),
            th.text(11, fade(if disabled { th.ink_dim } else { th.ink_faint })),
            sub.as_str(),
            r.w - pad * 2 - scaled(&th, 110),
        );
        // On the right: next, or what a press does, or how long it takes.
        let right = r.right() - pad;
        let words = if lit > 0.0 && first {
            Some("押すと始める")
        } else if lit > 0.0 {
            Some("押すと先にする")
        } else if first && !disabled {
            Some("次")
        } else {
            None
        };
        match words {
            Some(words) => {
                let _ = paint::text_right(
                    surface,
                    right,
                    th.text_top(cy, 11),
                    th.text(
                        11,
                        fade(if first && lit <= 0.0 {
                            look.live
                        } else {
                            th.ink_soft
                        }),
                    ),
                    words,
                    scaled(&th, 100),
                );
            }
            None => {
                let est = format::text(format_args!("{} 分", work.minutes));
                let _ = paint::text_right(
                    surface,
                    right,
                    th.text_top(cy, 11),
                    kit::digits(th.text(11, fade(th.ink_faint))),
                    est.as_str(),
                    scaled(&th, 60),
                );
            }
        }
    }
    let note_y = r.bottom() - pad - scaled(&th, 10);
    let note = if disabled {
        "夜間の実行を止めているので、順番は進みません"
    } else if look.state == ShellPartStateV1::Running && !look.trying {
        "1 件目を始めました。今動いているものに移ります"
    } else {
        "行を押すと先にします。1 件目を押すと始めます"
    };
    let _ = text_fit(
        surface,
        r.x + pad,
        note_y,
        th.text(11, if disabled { th.attention } else { th.ink_faint }),
        note,
        r.w - pad * 2,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if !look.trying
        && !matches!(
            look.state,
            ShellPartStateV1::Running | ShellPartStateV1::Done
        )
    {
        return look.state == ShellPartStateV1::Hover && look.within(TOUCH_MS);
    }
    let (now, was, since) = orders(look);
    if since == REST {
        return false;
    }
    let springing =
        (0..WAITING.len()).any(|item| match (place_of(was, item), place_of(now, item)) {
            (Some(from), Some(to)) => !settled(from, to, since),
            (Some(_), None) => since < SHOW_MS,
            _ => false,
        });
    springing || since < TICKER_MS + 45 || since < SHOW_MS * 2
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.changed_ms == 0 {
        look.value = FIRST_ORDER;
        look.was = FIRST_ORDER;
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let (now, _, _) = orders(look);
    let (_, n) = order(now);
    let rh = row_h(th);
    let top = r.y + scaled(th, 40);
    for at in 0..n {
        out.push(ShellRect {
            x: r.x + scaled(th, 6),
            y: top + at as i32 * rh + 1,
            w: r.w - scaled(th, 12),
            h: rh - 2,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = if tried.changed_ms == 0 {
        FIRST_ORDER
    } else {
        tried.value
    };
    let (rows, n) = order(value);
    let at = usize::from(control);
    if at >= n {
        return None;
    }
    let item = rows[at];
    let next = if at == 0 {
        // The first starts: it leaves the line.
        value | 1 << (GONE_SHIFT + item as u16)
    } else {
        // Put first: the others keep their order behind it.
        let gone = value & 0xF << GONE_SHIFT;
        let mut all = [0usize; 4];
        for (place, slot) in all.iter_mut().enumerate() {
            *slot = usize::from(value >> (place * 2) & 0b11);
        }
        let from = all.iter().position(|x| *x == item).unwrap_or(0);
        all[..=from].rotate_right(1);
        let mut order = 0u16;
        for (place, x) in all.iter().enumerate() {
            order |= (*x as u16) << (place * 2);
        }
        order | gone
    };
    Some(ShellPartsTryV1 { value, ..*tried }.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-queue",
    group: ShellPartGroupV1::Runs,
    name: "作業の待ち行列",
    role: "順番を待っている作業を、誰がするかと見込みの時間とともに並べる。行を押すと先にでき、行が滑って並び替わる。1 件目を押すと始まり、列から抜けて件数が回る",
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
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

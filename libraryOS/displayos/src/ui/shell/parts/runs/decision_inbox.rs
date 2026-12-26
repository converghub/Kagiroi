//! decision-inbox（判断待ちの受け箱）: what waits for the person because
//! it lies outside the range that goes ahead by itself — a new source to
//! fetch from, a kernel change that needs a restart, a raise of the limit of
//! the nightly runs — each with the reason the package service gave and how
//! long it has waited. A row opens to say what was checked and to take the
//! answer; answered, it closes up and leaves, the count rolls down and a
//! line says what was done, with the answer that takes it back.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Who, button, dot, row_wash, swap_words, text_fit, touch};

/// One thing waiting for the person.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Pending<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub waited: &'a str,
    pub who: Who,
    pub checked: &'a str,
    /// The answer that puts it in, and the one that leaves it.
    pub yes: &'a str,
    pub no: &'a str,
}

/// What waits: each is outside the range that goes ahead by itself, for the
/// reason the package service's verdict gives (`kind`).
const PENDING: [Pending<'static>; 3] = [
    Pending {
        title: "ripgrep 14.1.1 を入れる",
        kind: "範囲の外: 新しい出どころからの取得",
        waited: "12 分",
        who: Who::Guest,
        checked: "署名を確認済み · 求める権限は作業フォルダの読み取りだけ",
        yes: "入れる",
        no: "断る",
    },
    Pending {
        title: "fork のページの複製で比較を省く",
        kind: "範囲の外: カーネルの変更（再起動が要る）",
        waited: "6 時間",
        who: Who::Host,
        checked: "複製した VM で合格 · fork が 18% 速い",
        yes: "次の再起動で入れる",
        no: "断る",
    },
    Pending {
        title: "夜間の自動実行の上限を変える",
        kind: "範囲の外: 利用量の上限の変更",
        waited: "2 時間",
        who: Who::Host,
        checked: "上限の 62% を 80% にする案 · ホスト側の Claude から",
        yes: "変える",
        no: "断る",
    },
];

/// In the sample's value: the row open, which were answered, and which of
/// those were left rather than put in.
const OPEN: u16 = 0b11;
const ANSWERED_SHIFT: u16 = 2;
const LEFT_SHIFT: u16 = 5;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 430),
        scaled(th, 40) + row_h(th) * PENDING.len() as i32 + open_h(th) + scaled(th, 30),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 38)
}

fn open_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 58)
}

/// The value the part shows in `look`, and the one before.
fn values(look: &PartLook) -> (u16, u16, u64) {
    if look.trying {
        return (look.value, look.was, look.value_since_ms);
    }
    let since = if look.at_rest_now() || look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Pressed => (1, 0, since),
        ShellPartStateV1::Running => (1, 0, REST),
        ShellPartStateV1::Done => (0b111 << ANSWERED_SHIFT, 0b011 << ANSWERED_SHIFT, since),
        _ => (0, 0, REST),
    }
}

fn answered(value: u16, at: usize) -> bool {
    value >> (ANSWERED_SHIFT + at as u16) & 1 != 0
}

fn open_row(value: u16) -> Option<usize> {
    let open = usize::from(value & OPEN);
    (open > 0).then(|| open - 1)
}

/// How far each row stands: how far open, and how far gone.
fn row_shape(look: &PartLook, at: usize) -> (f32, f32) {
    let (now, was, since) = values(look);
    let t = if since == REST || look.clock_ms == 0 {
        1.0
    } else {
        ease_out(super::super::motion::progress(since, MOVE_MS))
    };
    let open_now = open_row(now) == Some(at) && !answered(now, at);
    let open_was = open_row(was) == Some(at) && !answered(was, at);
    let open = match (open_now, open_was) {
        (true, true) => 1.0,
        (true, false) => t,
        (false, true) => 1.0 - t,
        _ => 0.0,
    };
    let gone = match (answered(now, at), answered(was, at)) {
        (true, true) => 1.0,
        (true, false) => t,
        (false, true) => 1.0 - t,
        _ => 0.0,
    };
    (open, gone)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

/// Where the rows, the answers of the open one and the undo stand, in the
/// order the keyboard steps through them.
fn layout(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ([(ShellRect, Hit); 8], usize) {
    let pad = scaled(th, 12);
    let rh = row_h(th);
    let oh = open_h(th);
    let (now, _, _) = values(look);
    let mut out = [(ShellRect::EMPTY, Hit::Row(0)); 8];
    let mut n = 0;
    let mut y = r.y + scaled(th, 40);
    let mut answers = None;
    for at in 0..PENDING.len() {
        let (open, gone) = row_shape(look, at);
        let h = libm::roundf((rh as f32 + oh as f32 * open) * (1.0 - gone)) as i32;
        if !answered(now, at) {
            out[n] = (
                ShellRect {
                    x: r.x + pad / 2,
                    y,
                    w: r.w - pad,
                    h: rh - 2,
                },
                Hit::Row(at),
            );
            n += 1;
            if open_row(now) == Some(at) {
                answers = Some((at, y + rh + scaled(th, 22)));
            }
        }
        y += h;
    }
    if let Some((at, by)) = answers {
        let p = &PENDING[at];
        let bh = scaled(th, 24);
        let mut x = r.x + pad + scaled(th, 14);
        for (words, hit) in [(p.yes, Hit::Yes(at)), (p.no, Hit::No(at))] {
            let w = widgets::button_width(th, words);
            out[n] = (ShellRect { x, y: by, w, h: bh }, hit);
            n += 1;
            x += w + scaled(th, 6);
        }
    }
    if last_answer(look).is_some() {
        let words = "取り消す";
        let w = widgets::button_width(th, words);
        out[n] = (
            ShellRect {
                x: r.right() - pad - w,
                y: r.bottom() - pad - scaled(th, 24),
                w,
                h: scaled(th, 24),
            },
            Hit::Undo,
        );
        n += 1;
    }
    (out, n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Row(usize),
    Yes(usize),
    No(usize),
    Undo,
}

/// The answer just given, if any: the row, and whether it was left.
fn last_answer(look: &PartLook) -> Option<(usize, bool)> {
    let (now, was, _) = values(look);
    (0..PENDING.len())
        .find(|at| answered(now, *at) && !answered(was, *at))
        .map(|at| (at, now >> (LEFT_SHIFT + at as u16) & 1 != 0))
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let (now, was, since) = values(look);
    let waiting = (0..PENDING.len()).filter(|at| !answered(now, *at)).count();
    let waited_before = (0..PENDING.len()).filter(|at| !answered(was, *at)).count();
    // The head and the count.
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "判断待ち",
        r.w / 2,
    );
    let unit_w = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "件",
        scaled(&th, 20),
    );
    let digits = kit::digits(th.text(12, if waiting > 0 { th.ink } else { th.ink_faint }));
    let (old, new) = (
        format::text(format_args!("{waited_before}")),
        format::text(format_args!("{waiting}")),
    );
    kit::ticker(
        surface,
        r.right() - pad - unit_w - scaled(&th, 4),
        th.text_top(head_cy, 12),
        digits,
        old.as_str(),
        new.as_str(),
        2,
        (since != REST && look.clock_ms != 0 && waiting != waited_before).then_some(since),
        TICKER_MS,
    );
    let (hits, n) = layout(&th, r, look);
    let control_of = |hit: Hit| {
        hits[..n]
            .iter()
            .position(|(_, h)| *h == hit)
            .map(|c| c as u8)
    };
    let rh = row_h(&th);
    let oh = open_h(&th);
    let mut y = r.y + scaled(&th, 40);
    for (at, p) in PENDING.iter().enumerate() {
        let (open, gone) = row_shape(look, at);
        let h = libm::roundf((rh as f32 + oh as f32 * open) * (1.0 - gone)) as i32;
        if gone >= 1.0 {
            continue;
        }
        let strength = 1.0 - gone;
        let area = ShellRect {
            x: r.x + pad / 2,
            y,
            w: r.w - pad,
            h,
        };
        let fade = |c| kit::faded(look.ground, c, strength);
        kit::inside(surface, area, |surface, inner| {
            // The copy of the area has its own origin: move everything there.
            let (ox, oy) = (inner.x - area.x, inner.y - area.y);
            let r = ShellRect {
                x: r.x + ox,
                y: r.y + oy,
                ..r
            };
            let area = inner;
            let y = y + oy;
            let (lit, held) = control_of(Hit::Row(at)).map_or((0.0, false), |c| touch(look, c));
            row_wash(
                surface,
                ShellRect { h: h - 2, ..area },
                lit.max(open * 0.7),
                held,
            );
            let cy = y + rh / 2;
            let x = r.x + pad;
            // Who asks, then what, then how long it has waited.
            dot(
                surface,
                x as f32 + 3.0,
                (y + scaled(&th, 12)) as f32,
                3.0,
                p.who.color(&th),
                strength,
            );
            let waited = format::text(format_args!("{}待ち", p.waited));
            let waited_w = paint::text_right(
                surface,
                r.right() - pad,
                th.text_top(cy, 11),
                th.text(11, fade(th.ink_faint)),
                waited.as_str(),
                scaled(&th, 80),
            );
            let _ = text_fit(
                surface,
                x + scaled(&th, 12),
                y + scaled(&th, 4),
                th.text(12, fade(th.ink)).semibold(),
                p.title,
                r.right() - pad - waited_w - scaled(&th, 10) - x - scaled(&th, 12),
            );
            let _ = text_fit(
                surface,
                x + scaled(&th, 12),
                y + scaled(&th, 21),
                // Why it waits: in the color of what needs the person.
                th.text(11, fade(th.attention)),
                p.kind,
                r.w - pad * 2 - scaled(&th, 12),
            );
            // Opened: what was checked, and the answers.
            if open > 0.0 {
                let body_y = y + rh;
                let _ = text_fit(
                    surface,
                    x + scaled(&th, 14),
                    body_y,
                    th.text(11, kit::faded(look.ground, th.ink_soft, open * strength)),
                    p.checked,
                    r.w - pad * 2 - scaled(&th, 14),
                );
                let running = !look.trying && look.state == ShellPartStateV1::Running && at == 0;
                if running {
                    let icon = scaled(&th, 12) as f32;
                    let by = body_y + scaled(&th, 22) + scaled(&th, 12);
                    let turning = look.clock_ms != 0 && !look.at_rest_now();
                    spinner::draw_ring(
                        surface,
                        (x + scaled(&th, 14)) as f32 + icon / 2.0,
                        by as f32,
                        icon,
                        Spin::Turning(turning.then_some(look.clock_ms)),
                    );
                    let _ = paint::text(
                        surface,
                        x + scaled(&th, 32),
                        th.text_top(by, 11),
                        th.text(11, th.ink_soft),
                        "入れています · pkg add ripgrep（世代 43）",
                        r.w - pad * 2,
                    );
                } else {
                    for (hit, words, level) in [
                        (Hit::Yes(at), p.yes, ButtonLevel::Primary),
                        (Hit::No(at), p.no, ButtonLevel::Normal),
                    ] {
                        if let Some(c) = control_of(hit) {
                            let b = hits[usize::from(c)].0;
                            let b = ShellRect {
                                x: b.x + ox,
                                y: b.y + oy,
                                ..b
                            };
                            button(surface, b, look, c, words, level);
                        }
                    }
                }
            }
        });
        y += h;
    }
    if waiting == 0 {
        // It comes once the last row has gone.
        let strength = if since == REST || look.clock_ms == 0 {
            1.0
        } else {
            ease_out(super::super::motion::progress(
                since.saturating_sub(MOVE_MS),
                SHOW_MS,
            ))
        };
        let _ = paint::text(
            surface,
            r.x + pad,
            r.y + scaled(&th, 46),
            th.text(12, kit::faded(look.ground, th.ink_soft, strength)),
            "判断待ちはありません",
            r.w - pad * 2,
        );
    }
    // What was just done, with the answer that takes it back.
    if let Some((at, left)) = last_answer(look) {
        let cy = r.bottom() - pad - scaled(&th, 12);
        let words = format::text(format_args!(
            "「{}」を{}",
            PENDING[at].title,
            if left {
                "断りました"
            } else {
                "入れました"
            }
        ));
        let undo = control_of(Hit::Undo);
        let right = undo.map_or(r.right() - pad, |c| {
            hits[usize::from(c)].0.x - scaled(&th, 8)
        });
        let t = if since == REST || look.clock_ms == 0 {
            1.0
        } else {
            ease_out(super::super::motion::progress(since, SHOW_MS))
        };
        swap_words(
            surface,
            ShellRect {
                x: r.x + pad,
                y: cy - scaled(&th, 9),
                w: right - r.x - pad,
                h: scaled(&th, 18),
            },
            r.x + pad,
            th.text_top(cy, 11),
            None,
            words.as_str(),
            th.text(11, kit::faded(look.ground, th.ink_soft, t)),
            1.0,
            look.ground,
        );
        if let Some(c) = undo {
            button(
                surface,
                hits[usize::from(c)].0,
                look,
                c,
                "取り消す",
                ButtonLevel::Quiet,
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(MOVE_MS.max(TICKER_MS + 45).max(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done => look.within(MOVE_MS.max(TICKER_MS + 45) + SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Running && !look.trying {
        return out;
    }
    let (hits, n) = layout(th, r, look);
    for (rect, _) in &hits[..n] {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = super::super::default_try_look(tried, now_ms);
    let th = ShellThemeV1::MIDNIGHT;
    let r = ShellRect {
        x: 0,
        y: 0,
        w: 1_000,
        h: 1_000,
    };
    let (hits, n) = layout(&th, r, &look);
    let (_, hit) = *hits[..n].get(usize::from(control))?;
    let value = tried.value;
    let next = match hit {
        Hit::Row(at) => {
            let open = (at + 1) as u16;
            value & !OPEN | if value & OPEN == open { 0 } else { open }
        }
        Hit::Yes(at) => value & !OPEN | 1 << (ANSWERED_SHIFT + at as u16),
        Hit::No(at) => {
            value & !OPEN | 1 << (ANSWERED_SHIFT + at as u16) | 1 << (LEFT_SHIFT + at as u16)
        }
        Hit::Undo => {
            let (at, _) = last_answer(&look)?;
            value & !(1 << (ANSWERED_SHIFT + at as u16)) & !(1 << (LEFT_SHIFT + at as u16))
                | (at + 1) as u16
        }
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-inbox",
    group: ShellPartGroupV1::Runs,
    name: "判断待ちの受け箱",
    role: "自動で進める範囲の外で本人の判断を待っているものを、範囲の外である理由（新しい出どころ、カーネルの変更、利用量の上限）とともに並べる。開くと確かめた結果と答えが出て、答えると行が抜けて件数が回り、取り消せる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! review-center（確かめる場）: the changes self-improvement made, put
//! together to be checked: waiting, put in, left — a tab each with how many
//! it holds. In the waiting tab the changes that passed on the cloned VM
//! can be picked and put in together: while they go in each turns its
//! ring; then they leave the tab, the counts roll, and a line says what was
//! done with the answer that undoes it. A change that failed on the VM
//! cannot be picked.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{button, button_off, row_wash, text_fit, touch};

/// Where a change stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Where {
    Waiting,
    In,
    Left,
}

/// One change to check.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Change<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub size: &'a str,
    pub passed: bool,
}

const CHANGES: [(Change<'static>, Where); 5] = [
    (
        Change {
            title: "接続待ちの accept4 を止める",
            kind: "displayos · 動かしたまま",
            size: "+12 −4",
            passed: true,
        },
        Where::Waiting,
    ),
    (
        Change {
            title: "履歴検索で検索の文字を出す",
            kind: "displayos · 動かしたまま",
            size: "+31 −2",
            passed: true,
        },
        Where::Waiting,
    ),
    (
        Change {
            title: "TLB の全消去を減らす",
            kind: "カーネル · 再起動が要る",
            size: "+48 −19",
            passed: false,
        },
        Where::Waiting,
    ),
    (
        Change {
            title: "sendfile を Linux 互換に足す",
            kind: "libOS · 次の起動から",
            size: "+96 −0",
            passed: true,
        },
        Where::In,
    ),
    (
        Change {
            title: "fork のページの複製で比較を省く",
            kind: "カーネル · 再起動が要る",
            size: "+22 −7",
            passed: true,
        },
        Where::Left,
    ),
];
const TABS: [(&str, Where); 3] = [
    ("確認待ち", Where::Waiting),
    ("入れた", Where::In),
    ("見送った", Where::Left),
];

/// In the sample's value: the tab, the two changes that can be picked
/// (picked, put in, left).
const TAB: u16 = 0b11;
const PICKED: u16 = 2;
const PUT: u16 = 4;
const LEFT: u16 = 6;

/// How long putting in takes in the sample to try.
const WORK_MS: u64 = 1_400;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 440), scaled(th, 214))
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

/// Where change `at` stands with `value`.
fn place(value: u16, at: usize) -> Where {
    if at < 2 {
        if value >> (PUT + at as u16) & 1 != 0 {
            return Where::In;
        }
        if value >> (LEFT + at as u16) & 1 != 0 {
            return Where::Left;
        }
    }
    CHANGES[at].1
}

fn picked(value: u16, at: usize) -> bool {
    at < 2 && value >> (PICKED + at as u16) & 1 != 0
}

/// The value as the part shows it, the one before, since when it changed,
/// and whether the changes put in are still going in.
fn values(look: &PartLook) -> (u16, u16, u64, bool) {
    if look.trying {
        let going = look.state == ShellPartStateV1::Running;
        let since = if going {
            REST
        } else if look.state == ShellPartStateV1::Done
            && look.from == Some(ShellPartStateV1::Running)
        {
            look.since_ms
        } else {
            look.value_since_ms
        };
        return (look.value, look.was, since, going);
    }
    let since = if look.at_rest_now() || look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    let both = 0b11 << PICKED;
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => (both, both, REST, false),
        ShellPartStateV1::Running => (both | 0b11 << PUT, both, REST, true),
        ShellPartStateV1::Done => (0b11 << PUT, both, since, false),
        // One went in; the other could not and is still waiting, picked.
        ShellPartStateV1::Failed => (
            0b01 << PUT | 0b10 << PICKED,
            0b01 << PUT | both,
            since,
            false,
        ),
        _ => (0, 0, REST, false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Tab(usize),
    Pick(usize),
    PutIn,
    Leave,
    Undo,
}

struct Shape {
    hits: [(ShellRect, Hit); 8],
    count: usize,
}

fn tabs_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let pad = scaled(th, 12);
    ShellRect {
        x: r.x + pad,
        y: r.y + pad,
        w: r.w - pad * 2,
        h: scaled(th, 28),
    }
}

fn tab_labels(value: u16, was: u16, rolling: bool) -> [ShellText; 3] {
    core::array::from_fn(|t| {
        let count = |v: u16| {
            (0..CHANGES.len())
                .filter(|at| place(v, *at) == TABS[t].1)
                .count()
        };
        let n = if rolling { count(was) } else { count(value) };
        format::text(format_args!("{} {n}", TABS[t].0))
    })
}

fn shape(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Shape {
    let (value, was, _, going) = values(look);
    let pad = scaled(th, 12);
    let mut out = Shape {
        hits: [(ShellRect::EMPTY, Hit::Undo); 8],
        count: 0,
    };
    let mut add = |rect, hit| {
        if out.count < 8 {
            out.hits[out.count] = (rect, hit);
            out.count += 1;
        }
    };
    let labels = tab_labels(value, was, false);
    let refs: [&str; 3] = core::array::from_fn(|t| labels[t].as_str());
    let tabs = tabs_rect(th, r);
    let scroll = widgets::tab_scroll(th, &refs, tabs.w, 0);
    for (t, (x, w)) in widgets::tab_spans(th, &refs, tabs.x, scroll).enumerate() {
        add(
            ShellRect {
                x: x - 4,
                y: tabs.y,
                w: w + 8,
                h: tabs.h,
            },
            Hit::Tab(t),
        );
    }
    let tab = usize::from(value & TAB).min(2);
    if tab == 0 && !going {
        let top = tabs.bottom() + scaled(th, 36);
        let mut row = 0;
        for at in 0..CHANGES.len() {
            if place(value, at) != Where::Waiting {
                continue;
            }
            if at < 2 && CHANGES[at].0.passed {
                add(check_rect(th, r, top + row * row_h(th)), Hit::Pick(at));
            }
            row += 1;
        }
        if (0..2).any(|at| picked(value, at) && place(value, at) == Where::Waiting) {
            let (put, leave) = bulk_rects(th, r);
            add(put, Hit::PutIn);
            add(leave, Hit::Leave);
        }
    }
    // What went in can be undone once it is in.
    if undoable(value, was) && !going {
        let w = widgets::button_width(th, "元に戻す");
        add(
            ShellRect {
                x: r.right() - pad - w,
                y: r.bottom() - pad - scaled(th, 24),
                w,
                h: scaled(th, 24),
            },
            Hit::Undo,
        );
    }
    out
}

/// True when the last change put in or left something that can be undone.
fn undoable(value: u16, was: u16) -> bool {
    let moved = |v: u16| v >> PUT & 0b1111;
    moved(value) & !moved(was) != 0
}

fn check_rect(th: &ShellThemeV1, r: ShellRect, y: i32) -> ShellRect {
    let pad = scaled(th, 12);
    let s = scaled(th, 16);
    ShellRect {
        x: r.x + pad,
        y: y + (row_h(th) - s) / 2,
        w: s,
        h: s,
    }
}

fn bulk_rects(th: &ShellThemeV1, r: ShellRect) -> (ShellRect, ShellRect) {
    let pad = scaled(th, 12);
    let h = scaled(th, 24);
    let y = tabs_rect(th, r).bottom() + scaled(th, 6);
    let lw = widgets::button_width(th, "見送る");
    let pw = widgets::button_width(th, "まとめて入れる");
    let leave = ShellRect {
        x: r.right() - pad - lw,
        y,
        w: lw,
        h,
    };
    (
        ShellRect {
            x: leave.x - scaled(th, 6) - pw,
            y,
            w: pw,
            h,
        },
        leave,
    )
}

/// A small box that is ticked, drawn `ticked` of the way, lit `lit`.
pub(in super::super) fn draw_check(
    surface: &mut Surface<'_>,
    r: ShellRect,
    ticked: f32,
    lit: f32,
    accent: Rgb,
    enabled: bool,
) {
    let th = surface.th;
    let radius = scaled(&th, 4);
    if ticked > 0.0 && enabled {
        paint::fill_round_rect(surface, r, radius, accent, (255.0 * ticked.min(1.0)) as u8);
    }
    paint::stroke_round_rect(
        surface,
        r,
        radius,
        if enabled { th.ink_faint } else { th.line },
        if enabled {
            (150.0 + 100.0 * lit) as u8
        } else {
            th.line_alpha.max(40) / 2
        },
    );
    if ticked > 0.0 && enabled {
        kit::mark(
            surface,
            r.x as f32,
            r.y as f32,
            r.w as f32,
            kit::Mark::Check,
            ticked,
            th.card,
        );
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let (value, was, since, going) = values(look);
    let s = shape(&th, r, look);
    let control_of = |hit: Hit| {
        s.hits[..s.count]
            .iter()
            .position(|(_, h)| *h == hit)
            .map(|c| c as u8)
    };
    let tab = usize::from(value & TAB).min(2);
    let was_tab = usize::from(was & TAB).min(2);
    // The tabs, each with its count.
    // While changes go in, the counts stay as they were.
    let labels = tab_labels(if going { was } else { value }, was, false);
    let refs: [&str; 3] = core::array::from_fn(|t| labels[t].as_str());
    let slide = (look.trying && tab != was_tab && since != REST && look.clock_ms != 0).then(|| {
        (
            was_tab,
            ease_out(super::super::motion::progress(since, MOVE_MS)),
        )
    });
    let tabs = tabs_rect(&th, r);
    let _ = widgets::tabs(surface, tabs, &refs, tab, slide, look.live);
    // The counts roll when changes move from tab to tab.
    if since != REST && look.clock_ms != 0 && (value >> PUT) != (was >> PUT) {
        let old = tab_labels(value, was, true);
        let scroll = widgets::tab_scroll(&th, &refs, tabs.w, tab);
        for (t, (x, w)) in widgets::tab_spans(&th, &refs, tabs.x, scroll).enumerate() {
            if old[t].as_str() == labels[t].as_str() {
                continue;
            }
            let style = th.text(
                widgets::TAB_TEXT_PX,
                if t == tab { th.ink } else { th.ink_faint },
            );
            let digits = kit::digits(style);
            let cw = kit::ticker_width(digits, 1);
            let cy = tabs.y + (tabs.h - widgets::TAB_LINE_H) / 2;
            let cell = ShellRect {
                x: x + w - cw - 2,
                y: tabs.y,
                w: cw + 4,
                h: tabs.h - widgets::TAB_LINE_H - 1,
            };
            paint::fill_rect(surface, cell, look.ground);
            let o = old[t].as_str().rsplit(' ').next().unwrap_or("");
            let n = labels[t].as_str().rsplit(' ').next().unwrap_or("");
            kit::ticker(
                surface,
                x + w,
                th.text_top(cy, widgets::TAB_TEXT_PX),
                style,
                o,
                n,
                1,
                Some(since),
                TICKER_MS,
            );
        }
    }
    // The bar over the waiting tab: how many are picked and the answers.
    let bar_cy = tabs.bottom() + scaled(&th, 18);
    let picked_n = (0..2)
        .filter(|at| picked(value, *at) && place(value, *at) == Where::Waiting)
        .count();
    if tab == 0 {
        let words = if going {
            format::plain("入れ替え中 · 再起動はしません")
        } else if picked_n > 0 {
            format::text(format_args!("{picked_n} 件を選んでいます"))
        } else {
            format::plain("合格したものを選ぶと、まとめて入れられます")
        };
        let _ = paint::text(
            surface,
            r.x + pad,
            th.text_top(bar_cy, 11),
            th.text(
                11,
                if picked_n > 0 || going {
                    th.ink
                } else {
                    th.ink_faint
                },
            ),
            words.as_str(),
            r.w / 2 + scaled(&th, 40),
        );
        let (put, leave) = bulk_rects(&th, r);
        match (control_of(Hit::PutIn), control_of(Hit::Leave)) {
            (Some(p), Some(l)) => {
                button(
                    surface,
                    put,
                    look,
                    p,
                    "まとめて入れる",
                    ButtonLevel::Primary,
                );
                button(surface, leave, look, l, "見送る", ButtonLevel::Normal);
            }
            _ if !going => {
                button_off(surface, put, "まとめて入れる");
                button_off(surface, leave, "見送る");
            }
            _ => {}
        }
    }
    // The rows of the tab: those leaving close up, those coming rise in.
    let rh = row_h(&th);
    let top = tabs.bottom() + scaled(&th, 36);
    let t = if since == REST || look.clock_ms == 0 {
        1.0
    } else {
        ease_out(super::super::motion::progress(since, MOVE_MS))
    };
    let mut y = top;
    let mut shown = 0;
    for (at, (change, _)) in CHANGES.iter().enumerate() {
        let here_now = place(value, at) == TABS[tab].1 || (going && place(was, at) == TABS[tab].1);
        let here_was = place(was, at) == TABS[tab].1 && tab == was_tab;
        let height = match (here_now, here_was) {
            (true, true) => 1.0,
            (true, false) if tab == was_tab => t,
            (true, false) => 1.0,
            (false, true) => 1.0 - t,
            _ => 0.0,
        };
        if height <= 0.0 {
            continue;
        }
        let h = libm::roundf(rh as f32 * height) as i32;
        let area = ShellRect {
            x: r.x + pad / 2,
            y,
            w: r.w - pad,
            h,
        };
        let fade = |c| kit::faded(look.ground, c, height);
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
            let cy = y + rh / 2;
            let pick = control_of(Hit::Pick(at));
            let (lit, held) = pick.map_or((0.0, false), |c| touch(look, c));
            row_wash(surface, ShellRect { h: rh - 2, ..area }, lit * 0.6, held);
            let mut x = r.x + pad;
            if tab == 0 {
                let box_r = check_rect(&th, r, y);
                if going && picked(was, at) {
                    let icon = box_r.w as f32;
                    let turning = look.clock_ms != 0 && !look.at_rest_now();
                    spinner::draw_ring(
                        surface,
                        box_r.x as f32 + icon / 2.0,
                        cy as f32,
                        icon,
                        Spin::Turning(turning.then_some(look.clock_ms)),
                    );
                } else {
                    let ticked = picked(value, at);
                    let was_ticked = picked(was, at);
                    let tt = if ticked != was_ticked && look.trying {
                        let p = look.value_out(MOVE_MS);
                        if ticked { p } else { 1.0 - p }
                    } else {
                        f32::from(u8::from(ticked))
                    };
                    draw_check(surface, box_r, tt, lit, look.live, change.passed && at < 2);
                }
                x = box_r.right() + scaled(&th, 10);
            }
            let result = if change.passed { "合格" } else { "不合格" };
            let size_w = paint::text_right(
                surface,
                r.right() - pad,
                th.text_top(cy, 11),
                kit::digits(th.text(11, fade(th.ink_faint))),
                change.size,
                scaled(&th, 60),
            );
            let result_w = paint::text_right(
                surface,
                r.right() - pad - size_w - scaled(&th, 10),
                th.text_top(cy, 11),
                th.text(11, fade(if change.passed { th.ok } else { th.attention })),
                result,
                scaled(&th, 50),
            );
            let room = r.right() - pad - size_w - result_w - scaled(&th, 20) - x;
            let _ = text_fit(
                surface,
                x,
                y + scaled(&th, 4),
                th.text(12, fade(if change.passed { th.ink } else { th.ink_soft })),
                change.title,
                room,
            );
            let _ = text_fit(
                surface,
                x,
                y + scaled(&th, 20),
                th.text(11, fade(th.ink_faint)),
                change.kind,
                room,
            );
        });
        y += h;
        shown += 1;
    }
    if shown == 0 {
        let _ = paint::text(
            surface,
            r.x + pad,
            top + scaled(&th, 8),
            th.text(12, th.ink_soft),
            "ここにはまだありません",
            r.w - pad * 2,
        );
    }
    // What was done, with the answer that undoes it.
    if let Some(c) = control_of(Hit::Undo) {
        let moved = (value >> PUT) & !(was >> PUT) & 0b1111;
        let n = (moved & 0b11).count_ones() + (moved >> 2 & 0b11).count_ones();
        let left = moved >> 2 != 0;
        let words = format::text(format_args!(
            "{n} 件を{}",
            if left {
                "見送りました"
            } else {
                "入れました。再起動はしていません"
            }
        ));
        let rect = s.hits[usize::from(c)].0;
        let strength = if since == REST {
            1.0
        } else {
            ease_out(super::super::motion::progress(since, SHOW_MS))
        };
        let _ = text_fit(
            surface,
            r.x + pad,
            th.text_top(rect.y + rect.h / 2, 11),
            th.text(11, kit::faded(look.ground, th.ink_soft, strength)),
            words.as_str(),
            rect.x - scaled(&th, 8) - r.x - pad,
        );
        button(surface, rect, look, c, "元に戻す", ButtonLevel::Quiet);
    } else if !look.trying && look.state == ShellPartStateV1::Failed {
        let _ = text_fit(
            surface,
            r.x + pad,
            r.bottom() - pad - scaled(&th, 18),
            th.text(11, th.attention),
            "1 件は入れられず、前の版に戻しました（応答なし）",
            r.w - pad * 2,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    let settle = MOVE_MS.max(TICKER_MS + 45).max(SHOW_MS);
    if look.trying {
        return match look.state {
            ShellPartStateV1::Running => true,
            ShellPartStateV1::Done if look.from == Some(ShellPartStateV1::Running) => {
                look.within(settle)
            }
            _ => look.value_within(settle),
        };
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(settle),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
            look.from = None;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shape(th, r, look);
    for (rect, _) in &s.hits[..s.count] {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let th = ShellThemeV1::MIDNIGHT;
    let r = ShellRect {
        x: 0,
        y: 0,
        w: 1_000,
        h: 1_000,
    };
    let s = shape(&th, r, &look);
    let (_, hit) = *s.hits[..s.count].get(usize::from(control))?;
    let value = tried.value;
    let picks = value >> PICKED & 0b11;
    let quiet = |next: u16| {
        Some(
            ShellPartsTryV1 {
                state: ShellPartStateV1::Idle,
                from: None,
                ..*tried
            }
            .valued(next, now_ms),
        )
    };
    match hit {
        Hit::Tab(t) => quiet(value & !TAB | t as u16),
        Hit::Pick(at) => quiet(value ^ 1 << (PICKED + at as u16)),
        Hit::PutIn => Some(ShellPartsTryV1 {
            state: ShellPartStateV1::Running,
            from: Some(look.state),
            at_ms: now_ms,
            ..tried.valued(value & !(0b11 << PICKED) | picks << PUT, now_ms)
        }),
        Hit::Leave => quiet(value & !(0b11 << PICKED) | picks << LEFT),
        Hit::Undo => {
            let moved = (value >> PUT) & !(tried.was >> PUT) & 0b1111;
            let back_in = (moved & 0b11) | (moved >> 2 & 0b11);
            quiet(value & !(moved << PUT) | back_in << PICKED & !TAB)
        }
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "review-center",
    group: ShellPartGroupV1::Runs,
    name: "確かめる場",
    role: "自己改善で作られた変更を、確認待ち・入れた・見送ったの札に分けてまとめて確かめる。合格したものを選んでまとめて入れると、入れ替えの間だけ輪が回り、行が移って数が回る。元に戻せる",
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
    play_ms: 2_000,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

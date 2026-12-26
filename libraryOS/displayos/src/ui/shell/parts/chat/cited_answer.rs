//! cited-answer（根拠つきの答え）: an answer whose sentences carry the
//! numbers of what they rest on, with those sources under it: a file and
//! its line, the record of the system calls, the KLog2 records, a path of
//! evidence. The pointer on a number lights it and its source together; a
//! press keeps them lit. Asked to check its sources, the answer looks for
//! each in the version running now, one after another: a ring turns on the
//! one it looks at, a check lands on each that is there, and a cross on one
//! that changed since, whose number is then marked in the sentence too.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::badge::{self, Tag};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, PX, RichLine, Who, draw_rich, line_h, rich_w, wrap_rich};

/// What kind of record a source is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    /// A file, at a line.
    File,
    /// The record of the system calls a process made.
    Calls,
    /// Records of KLog2.
    Klog,
    /// A file of evidence a run left.
    Evidence,
}

impl Kind {
    pub(in super::super) const fn words(self) -> &'static str {
        match self {
            Self::File => "ファイル",
            Self::Calls => "呼び出し",
            Self::Klog => "KLog2",
            Self::Evidence => "証跡",
        }
    }
}

/// A source an answer rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Source<'a> {
    pub kind: Kind,
    /// Where it is: a path, with a line or a record's number.
    pub at: &'a str,
}

/// What a check found of a source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Found {
    /// Not checked.
    Unchecked,
    /// Being looked for, on the motion clock (`None`: still).
    Looking(Option<u64>),
    /// There as it was; the check drawn `drawn` of the way.
    There(f32),
    /// Changed since, or gone; the cross drawn `drawn` of the way.
    Changed(f32),
}

/// How high a source's row is.
pub(in super::super) fn source_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

/// The small square of a source's number, its left at `x` and its middle at
/// `cy`: lit `lit` by the pointer, kept lit `pinned`, struck when its
/// source changed.
pub(in super::super) fn draw_number(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    n: u8,
    lit: f32,
    pinned: f32,
    struck: bool,
    accent: Rgb,
    ground: Rgb,
) -> i32 {
    let th = surface.th;
    let side = scaled(&th, 14);
    let r = ShellRect {
        x,
        y: cy - side / 2,
        w: side,
        h: side,
    };
    let on = lit.max(pinned).clamp(0.0, 1.0);
    let edge = if struck { th.attention } else { accent };
    paint::fill_round_rect(surface, r, scaled(&th, 3), th.line, 14);
    if on > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 3), edge, (60.0 * on) as u8);
    }
    paint::stroke_round_rect(
        surface,
        r,
        scaled(&th, 3),
        if struck { th.attention } else { th.line },
        if struck { 200 } else { th.line_alpha.max(40) },
    );
    if pinned > 0.0 && !struck {
        paint::stroke_round_rect(surface, r, scaled(&th, 3), accent, (255.0 * pinned) as u8);
    }
    let words = format::text(format_args!("{n}"));
    let style = kit::digits(th.text(10, paint::mix(th.ink_soft, th.ink, on)));
    let w = paint::measure(words.as_str(), style);
    let _ = paint::text(
        surface,
        x + (side - w) / 2,
        th.text_top(cy, 10),
        style,
        words.as_str(),
        side,
    );
    let _ = ground;
    side
}

/// A source's row in `r`: its number, its kind, where it is cut to the
/// room, and what a check found at its right end; lit `lit`, kept lit
/// `pinned`.
pub(in super::super) fn draw_source(
    surface: &mut Surface<'_>,
    r: ShellRect,
    n: u8,
    source: &Source<'_>,
    found: Found,
    lit: f32,
    pinned: f32,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let on = lit.max(pinned).clamp(0.0, 1.0);
    if on > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 4), th.line, (18.0 * on) as u8);
    }
    if pinned > 0.0 {
        paint::fill_rect(
            surface,
            ShellRect {
                x: r.x,
                y: r.y + scaled(&th, 3),
                w: scaled(&th, 2),
                h: r.h - scaled(&th, 6),
            },
            kit::faded(ground, accent, pinned),
        );
    }
    let cy = r.y + r.h / 2;
    let struck = matches!(found, Found::Changed(_));
    let x = r.x + scaled(&th, 5);
    let nw = draw_number(surface, x, cy, n, lit, pinned, struck, accent, ground);
    let kind_x = x + nw + scaled(&th, 7);
    let kind_style = th.text(11, th.ink_faint);
    let kind_w = paint::text(
        surface,
        kind_x,
        th.text_top(cy, 11),
        kind_style,
        source.kind.words(),
        scaled(&th, 60),
    );
    let mark = scaled(&th, 12);
    let right = r.right() - scaled(&th, 6) - mark - scaled(&th, 6);
    let at_x = kind_x + kind_w + scaled(&th, 7);
    let at_style = kit::digits(th.text(11, paint::mix(th.ink_soft, th.ink, on)));
    let shown = ai_answer::fit(source.at, at_style, (right - at_x).max(0));
    let _ = paint::text(
        surface,
        at_x,
        th.text_top(cy, 11),
        at_style,
        &shown,
        (right - at_x).max(0),
    );
    let mx = r.right() - scaled(&th, 6) - mark;
    match found {
        Found::Unchecked => {}
        Found::Looking(clock) => spinner::draw_ring(
            surface,
            (mx + mark / 2) as f32,
            cy as f32,
            mark as f32,
            Spin::Turning(clock),
        ),
        Found::There(drawn) | Found::Changed(drawn) => {
            let which = if struck {
                kit::Mark::Cross
            } else {
                kit::Mark::Check
            };
            kit::mark(
                surface,
                mx as f32,
                (cy - mark / 2) as f32,
                mark as f32,
                which,
                drawn,
                spinner::mark_color(&th, which),
            );
        }
    }
}

/// Sentences that cite sources: each sentence's words, then the numbers of
/// its sources after them, on its last line when they fit there. Returns
/// how high it is.
pub(in super::super) fn draw_cited(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    w: i32,
    sentences: &[(&str, &[u8])],
    lit: &dyn Fn(u8) -> (f32, f32, bool),
    accent: Rgb,
    ground: Rgb,
) -> i32 {
    let th = surface.th;
    let style = th.text(PX, th.ink);
    let lh = line_h(&th);
    let side = scaled(&th, 14);
    let gap = scaled(&th, 3);
    let mut top = y;
    for (words, cites) in sentences {
        let mut lines = [RichLine::EMPTY; 6];
        let n = wrap_rich(words, style, w, &mut lines);
        let mut end_x = x;
        for (k, line) in lines[..n].iter().enumerate() {
            end_x = draw_rich(
                surface,
                clip,
                x,
                top + k as i32 * lh + lh / 2,
                *line,
                style,
                ground,
            );
        }
        let numbers_w = cites.len() as i32 * (side + gap);
        let (mut nx, mut ncy) = (end_x + gap, top + (n as i32 - 1) * lh + lh / 2);
        let mut used = n as i32;
        if nx + numbers_w > x + w {
            nx = x;
            ncy += lh;
            used += 1;
        }
        for cite in cites.iter() {
            let (l, p, struck) = lit(*cite);
            if clip.contains(nx, ncy) {
                let _ = draw_number(surface, nx, ncy, *cite, l, p, struck, accent, ground);
            }
            nx += side + gap;
        }
        top += used * lh;
    }
    top - y
}

// ---- the sample: why the CPU was busy, with its sources -----------------------------------

const SENTENCES: [(&str, &[u8]); 2] = [
    ("原因は displayos の `accept4` の空回りでした。", &[1, 2]),
    ("直した版では毎秒 0 回です。", &[3]),
];
const SOURCES: [Source<'static>; 3] = [
    Source {
        kind: Kind::Calls,
        at: "syscalls/displayos-10s.json",
    },
    Source {
        kind: Kind::File,
        at: "displayos/src/runtime/listen.rs:41",
    },
    Source {
        kind: Kind::Evidence,
        at: "evidence/clone-vm/compare.json",
    },
];
/// The source the failed check finds changed.
const CHANGED: usize = 1;
/// How long the sample looks for each source.
const LOOK_MS: u64 = 420;

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn pad(th: &ShellThemeV1) -> i32 {
    scaled(th, 10)
}

/// How high the sentences are.
fn sentences_h(th: &ShellThemeV1) -> i32 {
    let style = th.text(PX, th.ink);
    let w = width(th) - pad(th) * 2;
    let side = scaled(th, 14);
    let gap = scaled(th, 3);
    SENTENCES
        .iter()
        .map(|(words, cites)| {
            let mut lines = [RichLine::EMPTY; 6];
            let n = wrap_rich(words, style, w, &mut lines);
            let last = rich_w(lines[n - 1].text, style, lines[n - 1].code);
            let extra = i32::from(last + gap + cites.len() as i32 * (side + gap) > w);
            (n as i32 + extra) * line_h(th)
        })
        .sum()
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th)
            + sentences_h(th)
            + scaled(th, 8)
            + source_h(th) * SOURCES.len() as i32
            + scaled(th, 10),
    )
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 32))
}

/// What the check of the sample found of source `k`, `t` into it
/// (`None`: long done), with `fails` when it finds one changed.
fn found_of(k: usize, t: Option<u64>, clock: u64, fails: bool) -> Found {
    let start = k as u64 * LOOK_MS;
    let changed = fails && k == CHANGED;
    match t {
        Some(t) if t < start => Found::Unchecked,
        Some(t) if t < start + LOOK_MS => Found::Looking((clock != 0).then_some(clock)),
        Some(t) => {
            let drawn = landed(Some(t - start - LOOK_MS));
            if changed {
                Found::Changed(drawn)
            } else {
                Found::There(drawn)
            }
        }
        None if changed => Found::Changed(1.0),
        None => Found::There(1.0),
    }
}

/// How long the check of the sample takes, its last mark drawn.
const fn check_ms() -> u64 {
    SOURCES.len() as u64 * LOOK_MS + kit::MARK_MS
}

/// What the head says at its right end.
fn tag_of(th: &ShellThemeV1, checking: bool, done: Option<bool>) -> Option<Tag<'static>> {
    match (checking, done) {
        (true, _) => Some(Tag {
            words: "確かめています",
            color: th.brand_low,
            mark: None,
        }),
        (_, Some(true)) => Some(Tag {
            words: "今の版にあります",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        }),
        (_, Some(false)) => Some(Tag {
            words: "1 件が変わっています",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        }),
        _ => None,
    }
}

/// The sample's answer in `r` (its card), each source's light and what
/// was found of it.
fn draw_card(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    lit: &dyn Fn(u8) -> (f32, f32),
    found: &dyn Fn(usize) -> Found,
    tag: Option<(Tag<'_>, Option<Tag<'_>>, f32)>,
) {
    let th = surface.th;
    let ground = th.card;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha.max(24));
    let pad = pad(&th);
    let head_cy = r.y + head_h(&th) / 2 + scaled(&th, 2);
    let tag_w = tag.map_or(0, |(now, _, _)| badge::width(&th, &now));
    let _ = ai_answer::draw_who(
        surface,
        r.x + pad,
        head_cy,
        r.right() - pad - tag_w - scaled(&th, 8),
        Who::Guest,
        "12:06",
        look.live,
        ground,
        1.0,
    );
    if let Some((now, before, t)) = tag {
        badge::draw_tag(
            surface,
            r.right() - pad,
            head_cy,
            &now,
            before.as_ref(),
            t,
            kit::mark_drawn(look),
            ground,
        );
    }
    let w = r.w - pad * 2;
    let y = r.y + head_h(&th) + scaled(&th, 2);
    let struck = |n: u8| matches!(found(usize::from(n) - 1), Found::Changed(_));
    let h = draw_cited(
        surface,
        r,
        r.x + pad,
        y,
        w,
        &SENTENCES,
        &|n| {
            let (l, p) = lit(n);
            (l, p, struck(n))
        },
        look.live,
        ground,
    );
    let rows_y = y + h + scaled(&th, 6);
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + pad,
            y: rows_y - scaled(&th, 3),
            w,
            h: 1,
        },
        th.line,
        th.line_alpha.max(20),
    );
    for (k, source) in SOURCES.iter().enumerate() {
        let n = k as u8 + 1;
        let (l, p) = lit(n);
        draw_source(
            surface,
            ShellRect {
                x: r.x + pad - scaled(&th, 4),
                y: rows_y + k as i32 * source_h(&th),
                w: w + scaled(&th, 8),
                h: source_h(&th),
            },
            n,
            source,
            found(k),
            l,
            p,
            look.live,
            ground,
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let since = moving.then_some(look.since_ms);
    let lit = |n: u8| -> (f32, f32) {
        match state {
            ShellPartStateV1::Hover if n == 1 => (look.out(0, TOUCH_MS), 0.0),
            ShellPartStateV1::Pressed if n == 2 => (1.0, look.out(0, TOUCH_MS)),
            _ => (0.0, 0.0),
        }
    };
    let checking = matches!(
        state,
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed
    );
    let found = |k: usize| -> Found {
        if !checking {
            return Found::Unchecked;
        }
        match state {
            // On its own the running state shows the second source looked
            // for, the first found.
            ShellPartStateV1::Running => {
                let t = LOOK_MS + since.map_or(LOOK_MS / 2, |t| t.min(LOOK_MS - 1));
                found_of(k, Some(t), look.clock_ms, false)
            }
            _ => {
                let t = since.map(|t| t + LOOK_MS * 2);
                found_of(k, t, look.clock_ms, state == ShellPartStateV1::Failed)
            }
        }
    };
    let tag = match state {
        ShellPartStateV1::Running => tag_of(&th, true, None).map(|t| (t, None, 1.0)),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            let ok = state == ShellPartStateV1::Done;
            let after = look.since_ms.saturating_sub(LOOK_MS + kit::MARK_MS / 2);
            let t = if moving {
                super::super::super::motion::ease_out(super::super::motion::progress(
                    after, MOVE_MS,
                ))
            } else {
                1.0
            };
            tag_of(&th, false, Some(ok)).map(|now| (now, tag_of(&th, true, None), t))
        }
        _ => None,
    };
    draw_card(surface, r, look, &lit, &found, tag);
}

// ---- the sample to try: the numbers, and checking ----------------------------------------

/// The sample's value: which source is kept lit (0 none, 1 to 3), and that
/// a check was asked for (the state is running, then done).
const PINNED: u16 = 3;

fn check_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let words = "根拠を確かめる";
    let w = widgets::button_width(th, words);
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w,
        h,
    }
}

/// Where the numbers of the sample's sentences are, in the order of the
/// sources they stand for, in its card `r`.
fn number_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let style = th.text(PX, th.ink);
    let pad = pad(th);
    let w = r.w - pad * 2;
    let lh = line_h(th);
    let side = scaled(th, 14);
    let gap = scaled(th, 3);
    let mut out = [ShellRect::EMPTY; 3];
    let mut top = r.y + head_h(th) + scaled(th, 2);
    for (words, cites) in SENTENCES {
        let mut lines = [RichLine::EMPTY; 6];
        let n = wrap_rich(words, style, w, &mut lines);
        let last = rich_w(lines[n - 1].text, style, lines[n - 1].code);
        let mut nx = r.x + pad + last + gap;
        let mut cy = top + (n as i32 - 1) * lh + lh / 2;
        let mut used = n as i32;
        if nx + cites.len() as i32 * (side + gap) > r.x + pad + w {
            nx = r.x + pad;
            cy += lh;
            used += 1;
        }
        for cite in cites.iter() {
            out[usize::from(*cite) - 1] = ShellRect {
                x: nx - 2,
                y: cy - side / 2 - 2,
                w: side + 4,
                h: side + 4,
            };
            nx += side + gap;
        }
        top += used * lh;
    }
    out
}

fn card_of(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 32),
        ..r
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let card = card_of(&th, r);
    let since = value_since(look);
    let (now, was) = (look.value & PINNED, look.was & PINNED);
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let lit = |n: u8| -> (f32, f32) {
        let n16 = u16::from(n);
        let pin = match (was == n16, now == n16) {
            (false, true) => eased(since, 0, TOUCH_MS),
            (true, false) => 1.0 - eased(since, 0, TOUCH_MS),
            (_, on) => f32::from(u8::from(on)),
        };
        (look.lit(n - 1), pin)
    };
    let checked = look.state != ShellPartStateV1::Idle;
    let t = moving.then_some(look.since_ms);
    let found = |k: usize| -> Found {
        if checked {
            found_of(k, t, look.clock_ms, false)
        } else {
            Found::Unchecked
        }
    };
    let tag = if checked {
        let done = !moving || look.since_ms >= SOURCES.len() as u64 * LOOK_MS;
        if done {
            let after = look.since_ms.saturating_sub(SOURCES.len() as u64 * LOOK_MS);
            let tt = if moving {
                super::super::super::motion::ease_out(super::super::motion::progress(
                    after, MOVE_MS,
                ))
            } else {
                1.0
            };
            tag_of(&th, false, Some(true)).map(|now| (now, tag_of(&th, true, None), tt))
        } else {
            tag_of(&th, true, None).map(|now| (now, None, 1.0))
        }
    } else {
        None
    };
    let mut card_look = *look;
    // The tag's mark lands as the check ends.
    if checked && moving {
        card_look.since_ms = look.since_ms.saturating_sub(SOURCES.len() as u64 * LOOK_MS);
    }
    draw_card(surface, card, &card_look, &lit, &found, tag);
    let b = check_rect(&th, r);
    let touch = look.touch_of(3);
    let busy = checked && moving && look.since_ms < check_ms();
    if busy {
        paint::stroke_round_rect(surface, b, widgets::BUTTON_RADIUS, th.line, 30);
        let style = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
        let words = "確かめています";
        let w = paint::measure(words, style);
        let _ = paint::text(
            surface,
            b.x + (b.w - w) / 2,
            th.text_top(b.y + b.h / 2, widgets::BUTTON_TEXT_PX),
            style,
            words,
            b.w,
        );
    } else {
        widgets::button(
            surface,
            b,
            if checked {
                "もう一度確かめる"
            } else {
                "根拠を確かめる"
            },
            ButtonLevel::Normal,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let checking = look.state != ShellPartStateV1::Idle && look.within(check_ms() + MOVE_MS);
        return checking || look.value_within(TOUCH_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(LOOK_MS + kit::MARK_MS + MOVE_MS)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for n in number_rects(th, card_of(th, r)) {
            out.push(n);
        }
        let busy = look.state != ShellPartStateV1::Idle
            && !look.at_rest_now()
            && look.since_ms < check_ms();
        if !busy {
            out.push(check_rect(th, r));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    match control {
        0..=2 => {
            let n = u16::from(control) + 1;
            let pinned = tried.value & PINNED;
            let next = (tried.value & !PINNED) | if pinned == n { 0 } else { n };
            Some(tried.valued(next, now_ms))
        }
        3 => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "cited-answer",
    group: ShellPartGroupV1::Chat,
    name: "根拠つきの答え",
    role: "答えの文に、根拠（ファイルの行、システムコールの記録、KLog2、証跡）の番号を付けて下に並べる。今の版にまだあるかを確かめられる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: check_ms() + MOVE_MS + SHOW_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

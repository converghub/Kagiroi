//! approval-card（承認のカード）: a change an agent asks to make, with
//! what it found, what it changes and what the check of it said, and the
//! answers to give. Pressed, the button becomes the progress of the work,
//! a band runs along the card and the tag says it is at work; then the tag
//! and the lines make way for what came of it, with the answer that takes
//! it back.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::{self, Tag};
use super::super::base::button::{self, Words};
use super::super::base::card;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How long the sample's work takes.
const WORK_MS: u64 = 1_500;

/// Which way the sample went: putting the change in, taking it back out,
/// or leaving it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    In,
    Back,
    Left,
}

impl Way {
    const fn of(value: u16) -> Self {
        match value {
            1 => Self::Back,
            2 => Self::Left,
            _ => Self::In,
        }
    }
}

const FOUND: [(&str, &str); 3] = [
    ("見つけた問題", "displayos が accept4 を毎秒 約 5,000 回"),
    ("変更", "displayos の 1 ファイル"),
    ("複製した VM", "合格"),
];
const IN: [(&str, &str); 3] = [
    ("今の版", "9c41e0"),
    ("前の版", "3f2a77"),
    ("再起動", "していない"),
];
const BACK: [(&str, &str); 2] = [("今の版", "3f2a77"), ("戻した版", "9c41e0")];
const NOT_IN: [(&str, &str); 3] = [
    ("見つけた問題", "displayos が accept4 を毎秒 約 5,000 回"),
    ("試験", "複製した VM で 2 件が落ちた"),
    ("今の版", "3f2a77 のまま"),
];

const PUT: Words<'static> = Words {
    ready: "入れる",
    working: "入れ替え中",
    done: "入れた",
    failed: "入れられない",
};
const TAKE: Words<'static> = Words {
    ready: "戻す",
    working: "戻しています",
    done: "戻した",
    failed: "戻せない",
};
const AGAIN: Words<'static> = Words {
    ready: "もう一度入れる",
    working: "入れ替え中",
    done: "入れた",
    failed: "入れられない",
};

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 336), scaled(th, 146))
}

/// The answers the card offers in `look`, left to right: where each is,
/// what it says and at which level.
fn answers(
    th: &ShellThemeV1,
    r: ShellRect,
    look: &PartLook,
) -> ([(ShellRect, Words<'static>, ButtonLevel); 2], usize) {
    let pad = scaled(th, 12);
    let h = button::height(th);
    let y = r.bottom() - pad - h;
    let gap = scaled(th, 7);
    let mut out = [(ShellRect::EMPTY, PUT, ButtonLevel::Normal); 2];
    let mut n = 0;
    let mut x = r.x + pad;
    let mut add = |words: Words<'static>, level: ButtonLevel, wide: bool| {
        let w = if wide {
            widgets::button_width(th, words.ready).max(widgets::button_width(th, words.working))
        } else {
            widgets::button_width(th, words.ready)
        };
        out[n] = (ShellRect { x, y, w, h }, words, level);
        n += 1;
        x += w + gap;
    };
    let way = Way::of(look.value);
    match (look.state, way) {
        (_, Way::Left) => add(TAKE, ButtonLevel::Quiet, false),
        (ShellPartStateV1::Running, Way::Back) => add(TAKE, ButtonLevel::Normal, true),
        (ShellPartStateV1::Running, _) => add(PUT, ButtonLevel::Primary, true),
        (ShellPartStateV1::Done, Way::In) => add(TAKE, ButtonLevel::Normal, true),
        (ShellPartStateV1::Done, Way::Back) => add(AGAIN, ButtonLevel::Normal, true),
        (ShellPartStateV1::Failed, _) => {
            add(
                Words {
                    ready: "もう一度試す",
                    ..PUT
                },
                ButtonLevel::Primary,
                true,
            );
            add(
                Words {
                    ready: "見送る",
                    ..PUT
                },
                ButtonLevel::Normal,
                false,
            );
        }
        _ => {
            add(PUT, ButtonLevel::Primary, true);
            add(
                Words {
                    ready: "見送る",
                    ..PUT
                },
                ButtonLevel::Normal,
                false,
            );
        }
    }
    (out, n)
}

/// The tag the card shows in `state`, going `way`.
fn tag(th: &ShellThemeV1, state: ShellPartStateV1, way: Way) -> Tag<'static> {
    match (state, way) {
        (ShellPartStateV1::Running, _) => Tag {
            words: "入れ替え中",
            color: th.brand_low,
            mark: None,
        },
        (ShellPartStateV1::Done, Way::Back) => Tag {
            words: "戻した",
            color: th.ink_soft,
            mark: None,
        },
        (ShellPartStateV1::Done, _) => Tag {
            words: "入れた",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        },
        (ShellPartStateV1::Failed, _) => Tag {
            words: "入れられない",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        },
        (ShellPartStateV1::Disabled, _) => Tag {
            words: "確認待ち",
            color: th.ink_faint,
            mark: None,
        },
        _ => Tag {
            words: "確認待ち",
            color: th.attention,
            mark: None,
        },
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let way = Way::of(look.value);
    if way == Way::Left {
        draw_left(surface, r, look);
        return;
    }
    draw_card(surface, r, look, 0);
}

/// The card, `lift` pixels above its place.
fn draw_card(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, lift: i32) {
    let th = surface.th;
    let card_r = ShellRect { y: r.y - lift, ..r };
    let way = Way::of(look.value);
    let state = look.state;
    widgets::card(surface, card_r);
    if state == ShellPartStateV1::Running {
        card::draw_band(
            surface,
            card_r,
            if look.clock_ms != 0 {
                look.clock_ms
            } else {
                super::super::super::motion::BAND_MS / 3
            },
        );
    }
    let pad = scaled(&th, 12);
    let dim = state == ShellPartStateV1::Disabled;
    let title = th
        .text(13, if dim { th.ink_soft } else { th.ink })
        .semibold();
    let tag_now = tag(&th, state, way);
    let tag_w = badge::width(&th, &tag_now);
    let head_cy = card_r.y + pad + scaled(&th, 9);
    let _ = paint::text(
        surface,
        card_r.x + pad,
        th.text_top(head_cy, 13),
        title,
        "接続待ちの accept4 を止める",
        card_r.w - pad * 3 - tag_w,
    );
    let before = look.from.map(|from| tag(&th, from, way));
    badge::draw_tag(
        surface,
        card_r.right() - pad,
        head_cy,
        &tag_now,
        before.as_ref().filter(|b| b.words != tag_now.words),
        look.out(0, MOVE_MS),
        kit::mark_drawn(look),
        th.card,
    );
    // What the card says: what was found, then what came of it.
    let lines: &[(&str, &str)] = match (state, way) {
        (ShellPartStateV1::Done, Way::Back) => &BACK,
        (ShellPartStateV1::Done, _) => &IN,
        (ShellPartStateV1::Failed, _) => &NOT_IN,
        _ => &FOUND,
    };
    let arriving = (matches!(state, ShellPartStateV1::Done | ShellPartStateV1::Failed)
        && look.moves())
    .then_some(look.since_ms);
    card::draw_pairs(
        surface,
        card_r.x + pad,
        card_r.y + pad + scaled(&th, 26),
        card_r.w - pad * 2,
        lines,
        dim,
        arriving,
        th.card,
    );
    // The answers.
    let (buttons, n) = answers(&th, card_r, look);
    for (at, (b, words, level)) in buttons[..n].iter().enumerate() {
        let mut one = *look;
        one.ground = th.card;
        if at > 0 && state == ShellPartStateV1::Running {
            continue;
        }
        match state {
            // Only the answer that was given goes on with the work.
            ShellPartStateV1::Hover | ShellPartStateV1::Pressed if at > 0 => {
                one.state = ShellPartStateV1::Idle;
            }
            ShellPartStateV1::Done | ShellPartStateV1::Failed => {
                // What came of it offers its answers afresh.
                one.state = ShellPartStateV1::Idle;
            }
            _ => {}
        }
        let progress = if look.trying {
            look.progress(0, WORK_MS - 100)
        } else {
            0.62 * look.out(0, WORK_MS * 62 / 100)
        };
        button::draw_button(surface, *b, &one, *level, words, progress, at as u8);
    }
    if dim {
        let last = buttons[n.saturating_sub(1)].0;
        let x = last.right() + scaled(&th, 10);
        let _ = paint::text(
            surface,
            x,
            th.text_top(last.y + last.h / 2, 11),
            th.text(11, th.ink_faint),
            "ほかの入れ替えが終わるまで押せません",
            (card_r.right() - pad - x).max(0),
        );
    }
}

/// The card that was left: it rises a little and fades, and a line says so
/// with the answer that brings it back.
fn draw_left(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let t = look.out(0, SHOW_MS);
    if t < 1.0 {
        let mut was = *look;
        was.value = 0;
        was.state = ShellPartStateV1::Idle;
        was.from = None;
        // It rises inside its own place, and fades into the ground there.
        kit::inside(surface, r, |surface, r| {
            draw_card(surface, r, &was, libm::roundf(4.0 * t) as i32);
            paint::blend_rect(surface, r, look.ground, (255.0 * t) as u8);
        });
    }
    let strength = look.out(SHOW_MS / 2, SHOW_MS);
    let pad = scaled(&th, 12);
    let cy = r.y + pad + scaled(&th, 9);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(cy, 12),
        th.text(12, kit::faded(look.ground, th.ink_soft, strength)),
        "見送りました。変更は入れていません",
        r.w - pad * 2,
    );
    if strength > 0.0 {
        let (buttons, _) = answers(&th, r, look);
        let mut one = *look;
        one.state = ShellPartStateV1::Idle;
        let (b, words, level) = buttons[0];
        button::draw_button(surface, b, &one, level, &words, 0.0, 0);
    }
}

fn moving(look: &PartLook) -> bool {
    let way = Way::of(look.value);
    if way == Way::Left {
        return look.within(SHOW_MS + SHOW_MS / 2);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS + 3 * 45))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && !look.at_rest_now() && look.since_ms >= WORK_MS {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= WORK_MS;
    } else if tried.state == ShellPartStateV1::Running && look.at_rest_now() {
        look.state = ShellPartStateV1::Done;
        look.from = None;
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Running || look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let (buttons, n) = answers(th, r, look);
    for (b, _, _) in &buttons[..n] {
        out.push(*b);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let way = Way::of(look.value);
    let with = |state, value| ShellPartsTryV1 {
        state,
        from: Some(look.state),
        at_ms: now_ms,
        was: tried.value,
        value,
        ..*tried
    };
    Some(match (look.state, way, control) {
        (_, Way::Left, _) => with(ShellPartStateV1::Idle, 0),
        (ShellPartStateV1::Running, _, _) => return None,
        (ShellPartStateV1::Done, Way::In, _) => with(ShellPartStateV1::Running, 1),
        (ShellPartStateV1::Done, Way::Back, _) => with(ShellPartStateV1::Running, 0),
        (_, _, 1) => with(ShellPartStateV1::Idle, 2),
        _ => with(ShellPartStateV1::Running, 0),
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "approval-card",
    group: ShellPartGroupV1::Runs,
    name: "承認のカード",
    role: "エージェントが入れたい変更を、見つけた問題・変更・確かめた結果とともに見せ、入れる・見送るを決めてもらう。入れたあとは戻せる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: WORK_MS + 1_000,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

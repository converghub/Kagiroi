//! email-draft（報告の下書き）: the words of a change that Claude Code
//! wrote for it — the commit's title and what changed, why and how it was
//! checked — for the person to look over before it goes to Claude on the
//! host, which commits it. The head says whether the title keeps the rule
//! of commit messages (`type(scope): 要約`). Handed over, a ring turns
//! while it goes; taken, a check lands with the commit it became. A title
//! that does not keep the rule is not handed over: it is underlined where
//! it goes wrong, and the head says what to mend.
//!
//! Read for Kagiroi: there is no mail. What goes out is the report of a
//! change, and it goes to the host.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::badge::{self, Tag};
use super::super::base::card;
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{self, Frame, Tone, eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn title_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn buttons_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

// ---- the sample: the change that stops the busy accept4 ----------------------------------

const KEPT: &str = "fix(displayos): accept4 の空回りを止める";
const WRONG: &str = "accept4 を直した";
const BODY: [(&str, &str); 3] = [
    ("変更", "displayos の listen.rs（1 ファイル）"),
    ("理由", "待機中に accept4 を毎秒 約 5,000 回"),
    ("検証", "check 合格。複製した VM で 0 回"),
];
const HAND: &str = "ホスト側に渡す";
const MEND: &str = "タイトルを直す";
/// How long handing over takes in the sample.
const HAND_MS: u64 = 1_200;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th)
            + title_h(th)
            + scaled(th, 6)
            + card::pair_h(th) * BODY.len() as i32
            + scaled(th, 4)
            + buttons_h(th),
    )
}

fn buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 2] {
    let h = scaled(th, 24);
    let y = r.bottom() - h - scaled(th, 2);
    let w0 = widgets::button_width(th, HAND);
    let w1 = widgets::button_width(th, MEND);
    let x = r.x + scaled(th, 3);
    [
        (ShellRect { x, y, w: w0, h }, HAND),
        (
            ShellRect {
                x: x + w0 + scaled(th, 6),
                y,
                w: w1,
                h,
            },
            MEND,
        ),
    ]
}

/// How the head of the draft stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Head {
    /// The rule is kept, or not.
    Rule(bool),
    /// It goes to the host: the ring on the motion clock.
    Going(Option<u64>),
    /// The host took it; the check landing.
    Taken(Option<u64>),
    /// It cannot go yet.
    Wait,
}

/// What the sample shows.
struct Draft<'a> {
    title: &'a str,
    frame: Frame,
    caret: f32,
    head: Head,
    head_was: Option<(Head, f32)>,
    /// How far the wrong part of the title is underlined.
    wrong: f32,
    lit: [f32; 2],
    held: Option<usize>,
    dim: bool,
}

fn head_tag(th: &ShellThemeV1, head: Head) -> Option<Tag<'static>> {
    match head {
        Head::Rule(true) => Some(Tag {
            words: "規約どおり",
            color: th.ok,
            mark: None,
        }),
        Head::Rule(false) => Some(Tag {
            words: "タイトルを直す所 1",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        }),
        Head::Taken(_) => Some(Tag {
            words: "受け取りました",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        }),
        Head::Wait => Some(Tag {
            words: "確かめが済むまで渡せない",
            color: th.ink_faint,
            mark: None,
        }),
        Head::Going(_) => None,
    }
}

fn draw_draft(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, d: &Draft<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 3);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        "コミットの文 · 下書き",
        r.w / 2,
    );
    let right = r.right() - scaled(&th, 3);
    match d.head {
        Head::Going(clock) => {
            let size = scaled(&th, 12);
            spinner::draw_ring(
                surface,
                (right - size / 2) as f32,
                cy as f32,
                size as f32,
                Spin::Turning(clock),
            );
            let _ = paint::text_right(
                surface,
                right - size - scaled(&th, 6),
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                "ホスト側の Claude へ渡しています",
                r.w / 2,
            );
        }
        head => {
            if let Some(now) = head_tag(&th, head) {
                let before = d.head_was.and_then(|(h, _)| head_tag(&th, h));
                let t = d.head_was.map_or(1.0, |(_, t)| t);
                let drawn = match head {
                    Head::Taken(since) => landed(since),
                    _ => 1.0,
                };
                badge::draw_tag(
                    surface,
                    right,
                    cy,
                    &now,
                    before.as_ref().filter(|b| b.words != now.words),
                    t,
                    drawn,
                    ground,
                );
            }
        }
    }
    // The title, in a field of its own.
    let field = ShellRect {
        x: r.x + 2,
        y: r.y + head_h(&th),
        w: r.w - 4,
        h: title_h(&th),
    };
    text_field::draw_frame(surface, field, d.frame, look.live);
    let pad = text_field::pad(&th);
    let fcy = field.y + field.h / 2;
    let style = th
        .text(12, if d.dim { th.ink_soft } else { th.ink })
        .semibold();
    let clip = ShellRect {
        x: field.x + pad,
        y: field.y + 1,
        w: field.w - pad * 2,
        h: field.h - 2,
    };
    let tw = kit::text_in(surface, clip, clip.x, th.text_top(fcy, 12), style, d.title);
    if d.wrong > 0.0 {
        // The title has no type and scope: the line under its start says
        // where they belong.
        let w = paint::measure(
            &d.title[..d.title.find(' ').unwrap_or(d.title.len())],
            style,
        );
        let line = kit::intersect(
            ShellRect {
                x: clip.x,
                y: fcy + kit::line_h(style) / 2,
                w: libm::roundf(w as f32 * d.wrong) as i32,
                h: scaled(&th, 2),
            },
            clip,
        );
        paint::fill_rect(surface, line, th.attention);
    }
    if d.caret > 0.0 {
        let h = kit::line_h(style);
        paint::blend_rect(
            surface,
            kit::intersect(
                ShellRect {
                    x: clip.x + tw,
                    y: fcy - h / 2,
                    w: 1,
                    h,
                },
                clip,
            ),
            look.live,
            (255.0 * d.caret) as u8,
        );
    }
    card::draw_pairs(
        surface,
        x,
        field.bottom() + scaled(&th, 6),
        r.w - scaled(&th, 6),
        &BODY,
        d.dim,
        None,
        ground,
    );
    for (k, (b, words)) in buttons(&th, r).iter().enumerate() {
        if d.dim {
            paint::stroke_round_rect(surface, *b, widgets::BUTTON_RADIUS, th.line, 24);
            let st = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
            let w = paint::measure(words, st);
            let _ = paint::text(
                surface,
                b.x + (b.w - w) / 2,
                th.text_top(b.y + b.h / 2, widgets::BUTTON_TEXT_PX),
                st,
                words,
                b.w,
            );
            continue;
        }
        widgets::button(
            surface,
            *b,
            words,
            if k == 0 {
                ButtonLevel::Primary
            } else {
                ButtonLevel::Normal
            },
            d.lit[k],
            d.held == Some(k),
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut d = Draft {
        title: KEPT,
        frame: Frame::REST,
        caret: 0.0,
        head: Head::Rule(true),
        head_was: None,
        wrong: 0.0,
        lit: [0.0; 2],
        held: None,
        dim: false,
    };
    match look.state {
        ShellPartStateV1::Hover => d.lit[0] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            d.frame = Frame {
                lit: 1.0,
                focus: look.out(0, TOUCH_MS),
                ..Frame::REST
            };
            d.caret = look.out(0, TOUCH_MS);
        }
        ShellPartStateV1::Running => {
            d.head = Head::Going((look.clock_ms != 0).then_some(look.clock_ms));
        }
        ShellPartStateV1::Done => {
            d.head = Head::Taken(t.filter(|t| *t < kit::MARK_MS));
            d.head_was = Some((Head::Rule(true), look.out(0, MOVE_MS)));
        }
        ShellPartStateV1::Failed => {
            d.title = WRONG;
            d.frame = Frame {
                tone: Tone::Wrong(look.out(0, TOUCH_MS)),
                ..Frame::REST
            };
            d.head = Head::Rule(false);
            d.head_was = Some((Head::Rule(true), look.out(0, MOVE_MS)));
            d.wrong = look.out(TOUCH_MS, SHOW_MS);
        }
        ShellPartStateV1::Disabled => {
            d.dim = true;
            d.head = Head::Wait;
            d.frame = Frame {
                dim: true,
                ..Frame::REST
            };
        }
        ShellPartStateV1::Idle => {}
    }
    draw_draft(surface, r, look, &d);
}

// ---- the sample to try: mend the title, hand it over ----------------------------------------

/// The sample's value: the title is the wrong one; a hand over was refused.
const WRONG_TITLE: u16 = 1;
const REFUSED: u16 = 2;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let wrong = v & WRONG_TITLE != 0;
    let refused = v & REFUSED != 0;
    let k = eased(since, 0, TOUCH_MS);
    let lit = [look.lit(0), look.lit(1)];
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    let mut d = Draft {
        title: if wrong { WRONG } else { KEPT },
        frame: Frame {
            tone: if refused {
                Tone::Wrong(if was & REFUSED == 0 { k } else { 1.0 })
            } else {
                Tone::Plain
            },
            ..Frame::REST
        },
        caret: 0.0,
        head: Head::Rule(!wrong),
        head_was: (v != was && since.is_some())
            .then(|| (Head::Rule(was & WRONG_TITLE == 0), eased(since, 0, MOVE_MS))),
        wrong: if refused {
            eased(since, TOUCH_MS, SHOW_MS)
        } else {
            0.0
        },
        lit,
        held,
        dim: false,
    };
    match look.state {
        ShellPartStateV1::Running => {
            d.head = Head::Going(moving.then_some(look.clock_ms));
            d.head_was = None;
        }
        ShellPartStateV1::Done => {
            d.head = Head::Taken(
                moving
                    .then_some(look.since_ms)
                    .filter(|t| *t < kit::MARK_MS),
            );
            d.head_was = Some((Head::Rule(true), look.out(0, MOVE_MS)));
        }
        _ => {}
    }
    draw_draft(surface, r, look, &d);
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

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && !look.at_rest_now() && look.since_ms >= HAND_MS {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= HAND_MS;
    } else if tried.state == ShellPartStateV1::Running && look.at_rest_now() {
        look.state = ShellPartStateV1::Done;
        look.from = None;
    }
    look
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return match look.state {
            ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
            ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
            _ => false,
        } || look.value_within(TOUCH_MS + SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(TOUCH_MS + SHOW_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && look.state != ShellPartStateV1::Running {
        for (b, _) in buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let v = tried.value;
    match (control, look.state) {
        (_, ShellPartStateV1::Running) => None,
        // Hand it over: a title that breaks the rule is refused.
        (0, _) if v & WRONG_TITLE != 0 => Some(tried.valued(v | REFUSED, now_ms)),
        (0, ShellPartStateV1::Done) => Some(ShellPartsTryV1::start(tried.part, now_ms)),
        (0, _) => Some(ShellPartsTryV1 {
            state: ShellPartStateV1::Running,
            from: Some(look.state),
            at_ms: now_ms,
            ..*tried
        }),
        // Mend the title: the sample goes between the wrong one and the
        // one that keeps the rule.
        (1, _) => Some(
            ShellPartsTryV1 {
                state: ShellPartStateV1::Idle,
                from: None,
                ..*tried
            }
            .valued((v ^ WRONG_TITLE) & !REFUSED, now_ms),
        ),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "email-draft",
    group: ShellPartGroupV1::Chat,
    name: "報告の下書き",
    role: "Claude が書いた変更の文（コミットのタイトル、変更・理由・検証）を、ホスト側の Claude に渡す前に本人が見て直す。タイトルが規約に合うかを示す",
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
    play_ms: HAND_MS + MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};

//! comment-thread（やりとりの続き）: what was said about one change, in
//! order — by Claude Code in the guest, by Claude on the host, by the
//! person — with the field to answer at its foot. A reply that is sent
//! comes up under the others faint, with a ring while it goes; delivered,
//! it takes its full ink and a check by its time; when an answer arrives
//! the thread moves up to show it. A reply that did not arrive says so and
//! stays to be sent again. A thread of a change that was put in is closed.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{self, Frame, Tone, landed};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, Who, coming};

/// One thing said in a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Said<'a> {
    pub who: Who,
    pub when: &'a str,
    pub words: &'a str,
}

/// How a message of the person's stands on its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Way {
    /// Said and there (others' words, or the person's delivered long ago).
    There,
    /// Going: the ring on the motion clock.
    Going(Option<u64>),
    /// Delivered: the check landing.
    Delivered(Option<u64>),
    /// Not delivered: the cross landing.
    Lost(Option<u64>),
}

/// How high a message is.
pub(in super::super) fn said_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 40)
}

/// A message at the top of `r`, coming in as `coming` says.
pub(in super::super) fn draw_said(
    surface: &mut Surface<'_>,
    r: ShellRect,
    said: &Said<'_>,
    way: Way,
    coming: (i32, f32),
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = coming;
    if strength <= 0.0 {
        return;
    }
    let y = r.y + dy;
    let going = matches!(way, Way::Going(_));
    let strength = strength * if going { 0.6 } else { 1.0 };
    let who_cy = y + scaled(&th, 9);
    let end = ai_answer::draw_who(
        surface,
        r.x,
        who_cy,
        r.right(),
        said.who,
        said.when,
        accent,
        ground,
        strength,
    );
    let size = scaled(&th, 10);
    let mx = end + scaled(&th, 6);
    match way {
        Way::There => {}
        Way::Going(clock) => spinner::draw_ring(
            surface,
            (mx + size / 2) as f32,
            who_cy as f32,
            size as f32,
            Spin::Turning(clock),
        ),
        Way::Delivered(since) | Way::Lost(since) => {
            let which = if matches!(way, Way::Delivered(_)) {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                mx as f32,
                (who_cy - size / 2) as f32,
                size as f32,
                which,
                landed(since),
                spinner::mark_color(&th, which),
            );
        }
    }
    let x = r.x + ai_answer::who_d(&th) + scaled(&th, 7);
    let text_cy = who_cy + scaled(&th, 18);
    let ink = match way {
        Way::Lost(_) => th.attention,
        _ => th.ink_soft,
    };
    let style = th.text(12, kit::faded(ground, ink, strength));
    let shown = ai_answer::fit(said.words, style, r.right() - x);
    let _ = paint::text(
        surface,
        x,
        th.text_top(text_cy, 12),
        style,
        &shown,
        r.right() - x,
    );
}

// ---- the sample: the thread of the change that stops the busy accept4 ----------------------

const HEAD: &str = "変更 9c41e0 · accept4 の空回りを止める";
const THREAD: [Said<'static>; 3] = [
    Said {
        who: Who::Guest,
        when: "12:04",
        words: "直した版を作りました。証拠 2 件つき",
    },
    Said {
        who: Who::Host,
        when: "12:05",
        words: "ビルドと検査は合格。VM でも 0 回",
    },
    Said {
        who: Who::Person,
        when: "12:07",
        words: "入れる前に、戻し方を書いておいて",
    },
];
const REPLY: Said<'static> = Said {
    who: Who::Person,
    when: "12:09",
    words: "わかりました。入れます",
};
const ANSWER: Said<'static> = Said {
    who: Who::Guest,
    when: "12:09",
    words: "pkg undo で戻せます。前の版も残ります",
};
/// How long the sample's reply takes to arrive, and when the answer to it
/// comes after that.
const SEND_MS: u64 = 700;
const ANSWER_MS: u64 = 1_500;

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn field_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + said_h(th) * 3 + scaled(th, 4) + field_h(th) + 4,
    )
}

fn field_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + 2,
        y: r.bottom() - field_h(th) - 2,
        w: r.w - 4,
        h: field_h(th),
    }
}

fn send_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = field_rect(th, r);
    let w = widgets::button_width(th, "送る");
    let h = f.h - scaled(th, 8);
    ShellRect {
        x: f.right() - scaled(th, 4) - w,
        y: f.y + scaled(th, 4),
        w,
        h,
    }
}

/// What the sample shows: the messages (the last three in view, moved up
/// `scroll` of a message), each one's way and coming, and the field.
struct Thread<'a> {
    said: &'a [(Said<'a>, Way, Option<u64>)],
    /// How many messages are above the view, as a part of one at its end.
    scroll: f32,
    frame: Frame,
    field_words: &'a str,
    caret: f32,
    send: Option<(f32, bool)>,
    note: Option<(&'a str, Rgb)>,
}

fn draw_thread(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, t: &Thread<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 2),
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        HEAD,
        r.w,
    );
    let list = ShellRect {
        x: r.x + scaled(&th, 2),
        y: r.y + head_h(&th),
        w: r.w - scaled(&th, 4),
        h: said_h(&th) * 3,
    };
    let top = list.y - libm::roundf(t.scroll * said_h(&th) as f32) as i32;
    kit::inside(surface, list, |surface, at| {
        let (dx, dy) = (at.x - list.x, at.y - list.y);
        for (k, (said, way, since)) in t.said.iter().enumerate() {
            let y = top + dy + k as i32 * said_h(&th);
            if y + said_h(&th) < at.y || y > at.bottom() {
                continue;
            }
            draw_said(
                surface,
                ShellRect {
                    x: list.x + dx,
                    y,
                    w: list.w,
                    h: said_h(&th),
                },
                said,
                *way,
                coming(&th, *since),
                look.live,
                ground,
            );
        }
    });
    // The field to answer in.
    let f = field_rect(&th, r);
    text_field::draw_frame(surface, f, t.frame, look.live);
    let fcy = f.y + f.h / 2;
    let pad = text_field::pad(&th);
    let room = ShellRect {
        x: f.x + pad,
        y: f.y + 1,
        w: send_rect(&th, r).x - scaled(&th, 6) - f.x - pad,
        h: f.h - 2,
    };
    match t.note {
        Some((words, ink)) => {
            let _ = kit::text_in(
                surface,
                room,
                room.x,
                th.text_top(fcy, 11),
                th.text(11, ink),
                words,
            );
        }
        None if t.field_words.is_empty() => {
            text_field::draw_placeholder(surface, room, fcy, "返事を書く", 1.0, th.card);
        }
        None => {
            let style = th.text(12, th.ink);
            let w = kit::text_in(
                surface,
                room,
                room.x,
                th.text_top(fcy, 12),
                style,
                t.field_words,
            );
            if t.caret > 0.0 {
                let h = kit::line_h(style);
                paint::blend_rect(
                    surface,
                    kit::intersect(
                        ShellRect {
                            x: room.x + w,
                            y: fcy - h / 2,
                            w: 1,
                            h,
                        },
                        room,
                    ),
                    look.live,
                    (255.0 * t.caret) as u8,
                );
            }
        }
    }
    if let Some((lit, held)) = t.send {
        widgets::button(
            surface,
            send_rect(&th, r),
            "送る",
            if t.field_words.is_empty() {
                ButtonLevel::Quiet
            } else {
                ButtonLevel::Primary
            },
            lit,
            held,
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let base = [
        (THREAD[0], Way::There, None),
        (THREAD[1], Way::There, None),
        (THREAD[2], Way::There, None),
    ];
    let mut thread = Thread {
        said: &base,
        scroll: 0.0,
        frame: Frame::REST,
        field_words: "",
        caret: 0.0,
        send: Some((0.0, false)),
        note: None,
    };
    // The reply as it goes, arrives or is lost, and the thread moved up to
    // show it.
    let with_reply = |way: Way| {
        [
            base[0],
            base[1],
            base[2],
            (REPLY, way, t.filter(|t| *t < SHOW_MS)),
        ]
    };
    let moved = ease_out(progress(t.unwrap_or(u64::MAX), MOVE_MS));
    let going;
    let delivered;
    let lost;
    match look.state {
        ShellPartStateV1::Hover => {
            thread.frame = Frame {
                lit: look.out(0, TOUCH_MS),
                ..Frame::REST
            };
        }
        ShellPartStateV1::Pressed => {
            thread.frame = Frame {
                lit: 1.0,
                focus: look.out(0, TOUCH_MS),
                ..Frame::REST
            };
            thread.field_words = REPLY.words;
            thread.caret = look.out(0, TOUCH_MS);
        }
        ShellPartStateV1::Running => {
            going = with_reply(Way::Going((look.clock_ms != 0).then_some(look.clock_ms)));
            thread.said = &going;
            thread.scroll = moved;
            thread.send = None;
            thread.note = Some(("送っています", th.ink_faint));
        }
        ShellPartStateV1::Done => {
            delivered = [
                base[0],
                base[1],
                base[2],
                (REPLY, Way::Delivered(t.filter(|t| *t < kit::MARK_MS)), None),
            ];
            thread.said = &delivered;
            thread.scroll = 1.0;
        }
        ShellPartStateV1::Failed => {
            lost = [
                base[0],
                base[1],
                base[2],
                (REPLY, Way::Lost(t.filter(|t| *t < kit::MARK_MS)), None),
            ];
            thread.said = &lost;
            thread.scroll = 1.0;
            thread.frame = Frame {
                tone: Tone::Wrong(look.out(0, TOUCH_MS)),
                ..Frame::REST
            };
            thread.note = Some(("届きませんでした。Claude が止まっています", th.attention));
        }
        ShellPartStateV1::Disabled => {
            thread.frame = Frame {
                dim: true,
                ..Frame::REST
            };
            thread.send = None;
            thread.note = Some(("入れた変更なので閉じています", th.ink_dim));
        }
        ShellPartStateV1::Idle => {}
    }
    draw_thread(surface, r, look, &thread);
}

// ---- the sample to try: send the reply, and the answer comes ---------------------------------

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let base = [
        (THREAD[0], Way::There, None),
        (THREAD[1], Way::There, None),
        (THREAD[2], Way::There, None),
    ];
    let touch = look.touch_of(0);
    let send = Some((
        widgets::touch_amount(touch, None, false),
        touch == Touch::Pressed,
    ));
    if look.state == ShellPartStateV1::Idle {
        draw_thread(
            surface,
            r,
            look,
            &Thread {
                said: &base,
                scroll: 0.0,
                frame: Frame {
                    focus: 1.0,
                    ..Frame::REST
                },
                field_words: REPLY.words,
                caret: 1.0,
                send,
                note: None,
            },
        );
        return;
    }
    let t = if moving { look.since_ms } else { u64::MAX };
    let reply_way = if t < SEND_MS {
        Way::Going(moving.then_some(look.clock_ms))
    } else {
        Way::Delivered((t - SEND_MS < kit::MARK_MS).then(|| t - SEND_MS))
    };
    let answer_at = SEND_MS + ANSWER_MS;
    let all = [
        base[0],
        base[1],
        base[2],
        (REPLY, reply_way, (t < SHOW_MS).then_some(t)),
        (
            ANSWER,
            Way::There,
            (t >= answer_at && t - answer_at < SHOW_MS).then(|| t - answer_at),
        ),
    ];
    let shown = if t >= answer_at { 5 } else { 4 };
    let scroll = if t >= answer_at {
        1.0 + ease_out(progress(t - answer_at, MOVE_MS))
    } else {
        ease_out(progress(t, MOVE_MS))
    };
    draw_thread(
        surface,
        r,
        look,
        &Thread {
            said: &all[..shown],
            scroll,
            frame: Frame::REST,
            field_words: "",
            caret: 0.0,
            send: (t >= answer_at).then_some((0.0, false)),
            note: (t < SEND_MS).then_some(("送っています", surface.th.ink_faint)),
        },
    );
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

/// When the sample to try has come to rest after a reply.
const REPLIED_MS: u64 = SEND_MS + ANSWER_MS + SHOW_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.state == ShellPartStateV1::Running && look.within(REPLIED_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(kit::MARK_MS.max(TOUCH_MS))
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let resting = look.at_rest_now() || look.since_ms >= SEND_MS + ANSWER_MS;
    if look.trying && (look.state == ShellPartStateV1::Idle || resting) {
        out.push(send_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(match tried.state {
        ShellPartStateV1::Idle => tried.going(ShellPartStateV1::Running, now_ms),
        _ if now_ms.saturating_sub(tried.at_ms) >= SEND_MS + ANSWER_MS => {
            ShellPartsTryV1::start(tried.part, now_ms)
        }
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "comment-thread",
    group: ShellPartGroupV1::Chat,
    name: "やりとりの続き",
    role: "一つの変更へのやりとり（ゲストの Claude、ホスト側の Claude、本人）を順に並べ、下の欄から返事を送る。届いたかを印で示す",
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
    play_ms: REPLIED_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! chat-composer（頼みの入力）: where the person writes a request to
//! Claude Code in the guest: the words, the files, packages and evidence
//! added to it as tags under them, and at its foot whom it goes to and the
//! button that sends it. The box is the shell's field (`text_field`): the
//! pointer brightens it, the keyboard's focus rings it. Sent, the box is
//! ready for the next request and the button becomes the one that stops
//! the work; a ring turns at the foot while the work goes on. When the
//! answer came the foot says so with a check; when Claude Code stopped
//! answering it says that, and the request stays to be sent again. Without
//! a login the box is faint and says how to log in.
//!
//! As `text_field`, the part draws the words its owner gives it: the words
//! with the caret at their end.

extern crate alloc;

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::spinner::{self, Spin};
use super::super::base::tag_input;
use super::super::base::text_field::{self, Frame, Tone, eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, Who};

/// What the foot of the box says besides whom the request goes to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Foot<'a> {
    /// Whom it goes to.
    To,
    /// The work goes on: the ring, on the motion clock.
    Working(Option<u64>),
    /// It ended: a check and words, landing `since` ago.
    Done(&'a str, Option<u64>),
    /// It did not go, or the agent stopped: a cross and why.
    Failed(&'a str, Option<u64>),
    /// Words alone, faint.
    Note(&'a str),
}

/// What the box shows at one moment.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Composer<'a> {
    pub text: &'a str,
    pub placeholder: &'a str,
    /// How strong the caret at the end of the words is.
    pub caret: f32,
    /// The tags added to the request, and how far each has come in.
    pub tags: &'a [(&'a str, f32)],
    pub frame: Frame,
    pub foot: Foot<'a>,
    /// The button: its words, whether it is the strong one, how lit, held.
    pub button: (&'a str, bool, f32, bool),
    /// What the button said before, and how far its words changed.
    pub button_was: Option<(&'a str, f32)>,
}

fn line_h(th: &ShellThemeV1) -> i32 {
    ai_answer::line_h(th)
}

/// How many lines of words the box shows.
const LINES: usize = 2;

fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 32)
}

/// How high the box is.
pub(in super::super) fn box_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 8)
        + line_h(th) * LINES as i32
        + scaled(th, 4)
        + tag_input::tag_h(th)
        + scaled(th, 6)
        + foot_h(th)
}

/// The send button of a box `b`, for `words`.
pub(in super::super) fn button_rect(th: &ShellThemeV1, b: ShellRect, words: &str) -> ShellRect {
    let w = widgets::button_width(th, words).max(widgets::button_width(th, "止める"));
    let h = scaled(th, 24);
    ShellRect {
        x: b.right() - scaled(th, 6) - w,
        y: b.bottom() - foot_h(th) / 2 - h / 2,
        w,
        h,
    }
}

/// The box in `b`.
pub(in super::super) fn draw_composer(
    surface: &mut Surface<'_>,
    b: ShellRect,
    c: &Composer<'_>,
    accent: super::super::super::paint::Rgb,
) {
    let th = surface.th;
    text_field::draw_frame(surface, b, c.frame, accent);
    let pad = text_field::pad(&th);
    let room = ShellRect {
        x: b.x + pad,
        y: b.y + scaled(&th, 8),
        w: b.w - pad * 2,
        h: line_h(&th) * LINES as i32,
    };
    let ink = if c.frame.dim { th.ink_dim } else { th.ink };
    let style = th.text(text_field::PX, ink);
    let lh = line_h(&th);
    if c.text.is_empty() {
        text_field::draw_placeholder(surface, room, room.y + lh / 2, c.placeholder, 1.0, th.card);
        if c.caret > 0.0 {
            let h = kit::line_h(style);
            paint::blend_rect(
                surface,
                ShellRect {
                    x: room.x,
                    y: room.y + (lh - h) / 2,
                    w: 1,
                    h,
                },
                accent,
                (255.0 * c.caret) as u8,
            );
        }
    } else {
        // The words follow their end, as a field does.
        let mut lines = [""; 8];
        let n = kit::wrap(c.text, style, room.w, &mut lines);
        let first = n.saturating_sub(LINES);
        let mut end = (room.x, room.y + lh / 2);
        for (k, line) in lines[first..n].iter().enumerate() {
            let cy = room.y + k as i32 * lh + lh / 2;
            let w = kit::text_in(
                surface,
                room,
                room.x,
                th.text_top(cy, text_field::PX),
                style,
                line,
            );
            end = (room.x + w, cy);
        }
        if c.caret > 0.0 {
            let h = kit::line_h(style);
            paint::blend_rect(
                surface,
                kit::intersect(
                    ShellRect {
                        x: end.0,
                        y: end.1 - h / 2,
                        w: 1,
                        h,
                    },
                    room,
                ),
                accent,
                (255.0 * c.caret) as u8,
            );
        }
    }
    // The tags of what goes with the request.
    let tags_cy = room.bottom() + scaled(&th, 4) + tag_input::tag_h(&th) / 2;
    let mut x = room.x;
    let tags_clip = ShellRect {
        x: room.x,
        y: tags_cy - tag_input::tag_h(&th) / 2,
        w: room.w,
        h: tag_input::tag_h(&th),
    };
    kit::inside(surface, tags_clip, |surface, at| {
        let dx = at.x - tags_clip.x;
        let dy = at.y - tags_clip.y;
        let mut x = x + dx;
        for (words, grown) in c.tags {
            let w = tag_input::draw_tag(
                surface,
                x,
                tags_cy + dy,
                words,
                *grown,
                grown.clamp(0.0, 1.0),
                0.0,
                c.frame.dim,
                th.card,
            );
            x += w + scaled(&th, 5);
        }
    });
    for (words, grown) in c.tags {
        x += libm::roundf(tag_input::tag_w(&th, words) as f32 * grown.max(0.0)) as i32
            + scaled(&th, 5);
    }
    if c.tags.is_empty() && !c.frame.dim {
        let _ = paint::text(
            surface,
            room.x,
            th.text_top(tags_cy, 11),
            th.text(11, th.ink_dim),
            "添えるもの（ファイル、パッケージ、証跡）はありません",
            room.w,
        );
    }
    let _ = x;
    // The foot, under a hairline.
    let foot_top = b.bottom() - foot_h(&th);
    paint::blend_rect(
        surface,
        ShellRect {
            x: b.x + 1,
            y: foot_top,
            w: b.w - 2,
            h: 1,
        },
        th.line,
        th.line_alpha.max(20),
    );
    let (words, strong, lit, pressed) = c.button;
    let br = button_rect(&th, b, words);
    if c.frame.dim {
        paint::stroke_round_rect(surface, br, widgets::BUTTON_RADIUS, th.line, 24);
        let st = th.text(widgets::BUTTON_TEXT_PX, th.ink_dim);
        let w = paint::measure(words, st);
        let _ = paint::text(
            surface,
            br.x + (br.w - w) / 2,
            th.text_top(br.y + br.h / 2, widgets::BUTTON_TEXT_PX),
            st,
            words,
            br.w,
        );
    } else {
        let level = if strong {
            ButtonLevel::Primary
        } else {
            ButtonLevel::Normal
        };
        match c.button_was.filter(|(_, t)| *t < 1.0) {
            // The button's words make way for the new ones; its face is the
            // new one's.
            Some((old, t)) => {
                widgets::button(surface, br, "", level, lit, pressed);
                let ink = if strong { th.card } else { th.ink_soft };
                let st = th.text(widgets::BUTTON_TEXT_PX, ink);
                let ground = if strong { th.ink } else { th.card };
                let (ow, nw) = (paint::measure(old, st), paint::measure(words, st));
                let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.6;
                let place = super::super::motion::swap::swap(t, travel);
                let top = th.text_top(br.y + br.h / 2, widgets::BUTTON_TEXT_PX);
                let inner = kit::grown(br, -1);
                let _ = kit::text_in(
                    surface,
                    inner,
                    br.x + (br.w - ow) / 2,
                    top + libm::roundf(place.old_dy) as i32,
                    th.text(
                        widgets::BUTTON_TEXT_PX,
                        kit::faded(ground, ink, place.old_strength),
                    ),
                    old,
                );
                let _ = kit::text_in(
                    surface,
                    inner,
                    br.x + (br.w - nw) / 2,
                    top + libm::roundf(place.new_dy) as i32,
                    th.text(
                        widgets::BUTTON_TEXT_PX,
                        kit::faded(ground, ink, place.new_strength),
                    ),
                    words,
                );
            }
            None => widgets::button(surface, br, words, level, lit, pressed),
        }
    }
    let cy = foot_top + foot_h(&th) / 2;
    let fx = b.x + pad;
    let room_w = br.x - scaled(&th, 8) - fx;
    let note = th.text(11, th.ink_faint);
    match c.foot {
        Foot::To => {
            let _ = ai_answer::draw_who(
                surface,
                fx,
                cy,
                br.x - scaled(&th, 8),
                Who::Guest,
                "に頼む",
                accent,
                th.card,
                if c.frame.dim { 0.5 } else { 1.0 },
            );
        }
        Foot::Working(clock) => {
            let ring = scaled(&th, 12);
            spinner::draw_ring(
                surface,
                (fx + ring / 2) as f32,
                cy as f32,
                ring as f32,
                Spin::Turning(clock),
            );
            let _ = paint::text(
                surface,
                fx + ring + scaled(&th, 7),
                th.text_top(cy, 11),
                note,
                "Claude が作業しています",
                room_w - ring - scaled(&th, 7),
            );
        }
        Foot::Done(words, since) | Foot::Failed(words, since) => {
            let done = matches!(c.foot, Foot::Done(..));
            let size = scaled(&th, 11) as f32;
            let which = if done {
                kit::Mark::Check
            } else {
                kit::Mark::Cross
            };
            kit::mark(
                surface,
                fx as f32,
                cy as f32 - size / 2.0,
                size,
                which,
                landed(since),
                spinner::mark_color(&th, which),
            );
            let ink = if done { th.ink_soft } else { th.attention };
            let _ = paint::text(
                surface,
                fx + scaled(&th, 16),
                th.text_top(cy, 11),
                th.text(11, kit::faded(th.card, ink, eased(since, 0, SHOW_MS))),
                words,
                room_w - scaled(&th, 16),
            );
        }
        Foot::Note(words) => {
            let _ = paint::text(surface, fx, th.text_top(cy, 11), note, words, room_w);
        }
    }
}

// ---- the sample: a request about the busy CPU ----------------------------------------

const SENTENCES: [&str; 2] = [
    "待機中に displayos が CPU を使っている。",
    "原因を調べて直して",
];
const TAGS: [&str; 3] = ["listen.rs", "pkg ripgrep", "証跡 2 件"];
const PLACEHOLDER: &str = "Claude への頼み（Ctrl+Enter で送る）";
/// How long the sample's work takes after it is sent.
const WORK_MS: u64 = 2_400;
const DONE: &str = "答えが届きました · 14.2 秒";
const SILENT: &str = "Claude が 30 秒応答しません";

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

/// The box in a part's `r`: room for the focus's ring round it.
fn box_of(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + 3,
        y: r.y + 3,
        w: width(th) - 6,
        h: box_h(th),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), box_h(th) + 6)
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let since = moving.then_some(look.since_ms);
    let full = alloc::string::String::from(SENTENCES[0]) + SENTENCES[1];
    let some_tags = [(TAGS[0], 1.0), (TAGS[1], 1.0)];
    let frame = match state {
        ShellPartStateV1::Hover => Frame {
            lit: eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Pressed => Frame {
            lit: 1.0,
            focus: eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Running => Frame {
            focus: 1.0 - eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Failed => Frame {
            tone: Tone::Wrong(eased(since, 0, TOUCH_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Disabled => Frame {
            dim: true,
            ..Frame::REST
        },
        _ => Frame::REST,
    };
    let (text, tags): (&str, &[(&str, f32)]) = match state {
        ShellPartStateV1::Pressed | ShellPartStateV1::Failed => (&full, &some_tags),
        _ => ("", &[]),
    };
    let foot = match state {
        ShellPartStateV1::Running => Foot::Working((look.clock_ms != 0).then_some(look.clock_ms)),
        ShellPartStateV1::Done => Foot::Done(DONE, since.filter(|t| *t < kit::MARK_MS + SHOW_MS)),
        ShellPartStateV1::Failed => {
            Foot::Failed(SILENT, since.filter(|t| *t < kit::MARK_MS + SHOW_MS))
        }
        ShellPartStateV1::Disabled => Foot::Note("ログインしていません。claude /login"),
        _ => Foot::To,
    };
    let (button, button_was) = match state {
        ShellPartStateV1::Running => (
            ("止める", false, 0.0, false),
            Some(("送る", look.out(0, MOVE_MS))),
        ),
        ShellPartStateV1::Done => (
            ("送る", false, 0.0, false),
            Some(("止める", look.out(0, MOVE_MS))),
        ),
        ShellPartStateV1::Failed => (("送り直す", true, 0.0, false), None),
        ShellPartStateV1::Pressed => (("送る", true, 0.0, false), None),
        _ => (("送る", false, 0.0, false), None),
    };
    draw_composer(
        surface,
        box_of(&th, r),
        &Composer {
            text,
            placeholder: if state == ShellPartStateV1::Disabled {
                "ログインすると頼めます"
            } else {
                PLACEHOLDER
            },
            caret: match state {
                ShellPartStateV1::Pressed => eased(since, 0, TOUCH_MS),
                _ => 0.0,
            },
            tags,
            frame,
            foot,
            button,
            button_was,
        },
        look.live,
    );
}

// ---- the sample to try: write, add, send, stop -----------------------------------------

/// The sample's value: how many sentences are written (two bits), how many
/// tags are added (two bits), the box has the keyboard, the last send was
/// refused for being empty, the work was stopped.
const WRITTEN: u16 = 3;
const TAGGED: u16 = 3 << 2;
const FOCUS: u16 = 16;
const REFUSED: u16 = 32;
const STOPPED: u16 = 64;

fn written(v: u16) -> usize {
    usize::from(v & WRITTEN)
}

fn tagged(v: u16) -> usize {
    usize::from((v & TAGGED) >> 2)
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), box_h(th) + 6 + scaled(th, 32))
}

/// The buttons under the box of the sample: write a sentence, add a tag,
/// take the last tag out.
fn helper_rects(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 3] {
    let h = scaled(th, 24);
    let y = r.bottom() - h;
    let mut x = r.x + 3;
    core::array::from_fn(|k| {
        let words = ["1 文書く", "添える", "外す"][k];
        let w = widgets::button_width(th, words);
        let out = (ShellRect { x, y, w, h }, words);
        x += w + scaled(th, 6);
        out
    })
}

/// Whether the sample's work goes on at `look`.
fn working(look: &PartLook) -> bool {
    look.state == ShellPartStateV1::Running
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let state_since = (look.clock_ms != 0 && !look.at_rest_now()).then_some(look.since_ms);
    let full = SENTENCES[..written(v).min(2)].concat();
    // Tags come in growing; one taken out shrinks away.
    let mut tags = [("", 0.0f32); 3];
    let (n_now, n_was) = (tagged(v), tagged(was));
    let shown = n_now.max(n_was).min(3);
    for (k, slot) in tags[..shown].iter_mut().enumerate() {
        let grown = match (k < n_was, k < n_now) {
            (false, true) => super::super::super::motion::ease_spring(
                super::super::motion::progress(since.unwrap_or(u64::MAX), SHOW_MS),
            ),
            (true, false) => 1.0 - eased(since, 0, MOVE_MS),
            _ => 1.0,
        };
        *slot = (TAGS[k], grown);
    }
    let shown = if look.state == ShellPartStateV1::Running || look.state == ShellPartStateV1::Done {
        0
    } else {
        shown
    };
    let toward = |bit: u16, length: u64| {
        let k = eased(since, 0, length);
        match (was & bit != 0, v & bit != 0) {
            (false, true) => k,
            (true, false) => 1.0 - k,
            (_, on) => f32::from(u8::from(on)),
        }
    };
    let touch = look.touch_of(0);
    let refused = toward(REFUSED, TOUCH_MS);
    let frame = Frame {
        lit: widgets::touch_amount(touch, None, false),
        pressed: false,
        focus: toward(FOCUS, TOUCH_MS),
        tone: if refused > 0.0 {
            Tone::Wrong(refused)
        } else {
            Tone::Plain
        },
        dim: false,
    };
    let landing = state_since.filter(|t| *t < kit::MARK_MS + SHOW_MS);
    let foot = match look.state {
        ShellPartStateV1::Running => Foot::Working((look.clock_ms != 0).then_some(look.clock_ms)),
        ShellPartStateV1::Done => Foot::Done(DONE, landing),
        _ if v & STOPPED != 0 => Foot::Note("止めました。途中までの答えは残っています"),
        _ if v & REFUSED != 0 => Foot::Failed("何も書いていないので送れません", since),
        _ => Foot::To,
    };
    let bt = look.touch_of(1);
    let running = working(look);
    let words = if running { "止める" } else { "送る" };
    let button_was = match (look.state, look.from) {
        (ShellPartStateV1::Running, _) => Some(("送る", look.out(0, MOVE_MS))),
        (ShellPartStateV1::Done, Some(ShellPartStateV1::Running)) => {
            Some(("止める", look.out(0, MOVE_MS)))
        }
        _ if v & STOPPED != 0 && was & STOPPED == 0 => Some(("止める", eased(since, 0, MOVE_MS))),
        _ => None,
    };
    let strong = !running && !full.is_empty();
    draw_composer(
        surface,
        box_of(&th, r),
        &Composer {
            text: if running { "" } else { &full },
            placeholder: PLACEHOLDER,
            caret: if running {
                0.0
            } else {
                toward(FOCUS, TOUCH_MS)
            },
            tags: &tags[..shown],
            frame,
            foot,
            button: (
                words,
                strong,
                widgets::touch_amount(bt, None, false),
                bt == Touch::Pressed,
            ),
            button_was,
        },
        look.live,
    );
    for (k, (b, words)) in helper_rects(&th, r).iter().enumerate() {
        let usable = !running
            && match k {
                0 => written(v) < 2,
                1 => tagged(v) < 3,
                _ => tagged(v) > 0,
            };
        let touch = look.touch_of(k as u8 + 2);
        if usable {
            widgets::button(
                surface,
                *b,
                words,
                ButtonLevel::Normal,
                widgets::touch_amount(touch, None, false),
                touch == Touch::Pressed,
            );
        } else {
            paint::stroke_round_rect(surface, *b, widgets::BUTTON_RADIUS, th.line, 20);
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
        }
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

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The work ends by itself with the answer.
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

/// How long a change of the sample shows.
const CHANGE_MS: u64 = MOVE_MS + SHOW_MS + kit::MARK_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return match look.state {
            ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
            ShellPartStateV1::Done => look.within(CHANGE_MS),
            _ => false,
        } || look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(CHANGE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let b = box_of(th, r);
        out.push(ShellRect {
            h: b.h - foot_h(th),
            ..b
        });
        out.push(button_rect(th, b, "送る"));
        if !working(look) {
            for (rect, _) in helper_rects(th, r) {
                out.push(rect);
            }
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let v = tried.value & !(REFUSED | STOPPED);
    // Writing again after an answer starts a new request.
    let base = if look.state == ShellPartStateV1::Done {
        ShellPartsTryV1 {
            state: ShellPartStateV1::Idle,
            from: None,
            at_ms: now_ms,
            ..*tried
        }
    } else {
        *tried
    };
    let with = |value: u16| Some(base.valued(value, now_ms));
    match (control, look.state) {
        (1, ShellPartStateV1::Running) => {
            // Stopped: the request is not written again.
            let stopped = ShellPartsTryV1 {
                state: ShellPartStateV1::Idle,
                from: Some(ShellPartStateV1::Running),
                at_ms: now_ms,
                ..*tried
            };
            Some(stopped.valued(STOPPED, now_ms))
        }
        (_, ShellPartStateV1::Running) => None,
        (0, _) => with(v ^ FOCUS),
        (1, _) if written(v) == 0 => with(v | REFUSED | FOCUS),
        (1, _) => Some(
            ShellPartsTryV1 {
                state: ShellPartStateV1::Running,
                from: Some(ShellPartStateV1::Idle),
                at_ms: now_ms,
                ..base
            }
            .valued(0, now_ms),
        ),
        (2, _) if written(v) < 2 => with((v & !WRITTEN) | (v & WRITTEN) + 1 | FOCUS),
        (3, _) if tagged(v) < 3 => with((v & !TAGGED) | ((v & TAGGED) + (1 << 2))),
        (4, _) if tagged(v) > 0 => with((v & !TAGGED) | ((v & TAGGED) - (1 << 2))),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "chat-composer",
    group: ShellPartGroupV1::Chat,
    name: "頼みの入力",
    role: "Claude への頼みを書く欄。添えるファイルやパッケージを札で並べ、送る・止めるのボタンがある",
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
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
};

//! text-area（複数行の入力）: a box of several lines, as a request to an
//! agent or a memo. The words wrap at any character, as Japanese does; the
//! box grows a line at a time as they need it, and the count at its foot
//! rolls when it changes and turns to the attention color past the limit.
//! Sent, a check lands in the foot with what was done.
//!
//! As `text-field`, the part draws the text its owner gives it: the words,
//! the caret at their end and what is composed there.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::field::{self, Frame, Tone};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

extern crate alloc;

/// Most lines a box shows.
const LINES: usize = 5;

/// How high a line of the box is.
pub(in super::super) fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

/// How high a box of `lines` lines is, with its foot.
pub(in super::super) fn box_h(th: &ShellThemeV1, lines: f32) -> i32 {
    libm::roundf(line_h(th) as f32 * lines.max(1.0)) as i32 + scaled(th, 12) + foot_h(th)
}

fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

/// The lines `text` with `preedit` after it takes in `w`, at most `LINES`.
pub(in super::super) fn lines_of(th: &ShellThemeV1, text: &str, preedit: &str, w: i32) -> usize {
    let mut all = alloc::string::String::from(text);
    all.push_str(preedit);
    if all.is_empty() {
        return 1;
    }
    let mut out = [""; LINES];
    kit::wrap(&all, th.text(field::PX, [0; 3]), w, &mut out).max(1)
}

/// What a box shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Area<'a> {
    pub text: &'a str,
    pub preedit: &'a str,
    pub placeholder: &'a str,
    /// How strong the caret is at the end of the words.
    pub caret: f32,
    /// How many lines it is tall now (between two while it grows).
    pub lines: f32,
    /// The count at its foot, now and before, and since when it changed.
    pub count: (&'a str, &'a str, Option<u64>),
    /// The words at the left of its foot, their color and how strong.
    pub foot: (&'a str, Rgb, f32),
    /// The mark that landed at the left of its foot, and how far.
    pub mark: Option<(kit::Mark, f32)>,
    pub over: bool,
}

/// A box in `r` (its top; it is `area.lines` tall), its frame as `frame`
/// says.
pub(in super::super) fn draw_area(
    surface: &mut Surface<'_>,
    r: ShellRect,
    frame: Frame,
    area: &Area<'_>,
    accent: Rgb,
) {
    let th = surface.th;
    let b = ShellRect {
        h: box_h(&th, area.lines),
        ..r
    };
    field::draw_frame(surface, b, frame, accent);
    let pad = field::pad(&th);
    let room = ShellRect {
        x: b.x + pad,
        y: b.y + scaled(&th, 6),
        w: b.w - pad * 2,
        h: b.h - scaled(&th, 6) - foot_h(&th),
    };
    let ink = if frame.dim { th.ink_dim } else { th.ink };
    let style = th.text(field::PX, ink);
    let lh = line_h(&th);
    if area.text.is_empty() && area.preedit.is_empty() {
        field::draw_placeholder(
            surface,
            room,
            room.y + lh / 2,
            area.placeholder,
            1.0,
            th.card,
        );
        if area.caret > 0.0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    x: room.x,
                    y: room.y + (lh - kit::line_h(style)) / 2,
                    w: 1,
                    h: kit::line_h(style),
                },
                accent,
                (255.0 * area.caret) as u8,
            );
        }
    } else {
        // The words and what is composed after them, wrapped together; the
        // composed part in the accent and underlined.
        let mut all = alloc::string::String::from(area.text);
        all.push_str(area.preedit);
        let mut lines = [""; LINES];
        let n = kit::wrap(&all, style, room.w, &mut lines);
        let typed = area.text.len();
        let mut end = (room.x, room.y + lh / 2);
        for (k, line) in lines[..n].iter().enumerate() {
            // Where this line starts in `all`: the lines are pieces of it.
            let start = (line.as_ptr() as usize).saturating_sub(all.as_ptr() as usize);
            let stop = start + line.len();
            let cy = room.y + k as i32 * lh + lh / 2;
            let top = th.text_top(cy, field::PX);
            let split = typed.clamp(start, stop) - start;
            let (plain, composed) = line.split_at(split);
            let w = kit::text_in(surface, room, room.x, top, style, plain);
            let mut x = room.x + w;
            if !composed.is_empty() {
                let cw = kit::text_in(surface, room, x, top, th.text(field::PX, accent), composed);
                paint::fill_rect(
                    surface,
                    kit::intersect(
                        ShellRect {
                            x,
                            y: cy + kit::line_h(style) / 2 - 1,
                            w: cw,
                            h: 1,
                        },
                        room,
                    ),
                    accent,
                );
                x += cw;
            }
            end = (x, cy);
        }
        if area.caret > 0.0 {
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
                (255.0 * area.caret) as u8,
            );
        }
    }
    // The foot: what came of it at the left, the count at the right.
    let fy = b.bottom() - foot_h(&th) / 2 - scaled(&th, 3);
    let mut x = room.x;
    if let Some((mark, drawn)) = area.mark {
        x += field::draw_result(surface, x + scaled(&th, 12), fy, mark, drawn);
    }
    let (words, color, strength) = area.foot;
    let _ = kit::text_in(
        surface,
        b,
        x,
        th.text_top(fy, 11),
        th.text(11, kit::faded(th.card, color, strength)),
        words,
    );
    let (now, before, since) = area.count;
    let count_style = th.text(
        11,
        if area.over {
            th.attention
        } else {
            th.ink_faint
        },
    );
    let limit = " / 100";
    let limit_w = paint::measure(limit, kit::digits(count_style));
    let right = b.right() - pad;
    let _ = kit::text_in(
        surface,
        b,
        right - limit_w,
        th.text_top(fy, 11),
        kit::digits(count_style),
        limit,
    );
    kit::ticker(
        surface,
        right - limit_w,
        th.text_top(fy, 11),
        count_style,
        before,
        now,
        3,
        since,
        TICKER_MS,
    );
}

// ---- the sample: a request to Claude Code ---------------------------------------------

/// The sentences of the request, added one at a time in the sample to try.
const SENTENCES: [&str; 5] = [
    "accept4 の空回りを止めてください。",
    "複製した VM で試験を流し、合格したら知らせてください。",
    "変える前と後の CPU の使い方を、パネルの値で比べてください。",
    "入れる前に承認のカードで見せてください。",
    "戻すときの手順も書いておいてください。",
];
/// How long a request may be here: the sample's limit.
const LIMIT: usize = 100;
const PLACEHOLDER: &str = "Claude への頼み（Ctrl+Enter で送る）";

fn text_of(sentences: usize) -> alloc::string::String {
    SENTENCES[..sentences.min(SENTENCES.len())].concat()
}

fn count_text(n: usize) -> super::super::super::format::ShellText {
    super::super::super::format::text(format_args!("{n}"))
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 300)
}

fn room_w(th: &ShellThemeV1) -> i32 {
    width(th) - field::pad(th) * 2
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th) + scaled(th, 8), box_h(th, 3.0) + scaled(th, 8))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let b = ShellRect {
        x: r.x + scaled(&th, 4),
        y: r.y + scaled(&th, 4),
        w: width(&th),
        h: 0,
    };
    let (text, preedit) = match state {
        ShellPartStateV1::Idle | ShellPartStateV1::Hover | ShellPartStateV1::Pressed => {
            (alloc::string::String::new(), "")
        }
        ShellPartStateV1::Running => (text_of(1), "ふくせいしたVMで"),
        ShellPartStateV1::Failed => (text_of(5), ""),
        _ => (text_of(2), ""),
    };
    let n = text.chars().count() + preedit.chars().count();
    let lines = lines_of(&th, &text, preedit, room_w(&th)).min(3) as f32;
    let frame = match state {
        ShellPartStateV1::Hover => Frame {
            lit: kit::eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Pressed => Frame {
            lit: 1.0,
            pressed: true,
            focus: kit::eased(since, 0, TOUCH_MS),
            ..Frame::REST
        },
        ShellPartStateV1::Running => Frame {
            focus: 1.0,
            ..Frame::REST
        },
        ShellPartStateV1::Done => Frame {
            tone: Tone::Good(1.0 - kit::eased(since, MOVE_MS + SHOW_MS, SHOW_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Failed => Frame {
            focus: 1.0,
            tone: Tone::Wrong(kit::eased(since, 0, TOUCH_MS)),
            ..Frame::REST
        },
        ShellPartStateV1::Disabled => Frame {
            dim: true,
            ..Frame::REST
        },
        ShellPartStateV1::Idle => Frame::REST,
    };
    let count = count_text(n);
    let (foot, mark) = match state {
        ShellPartStateV1::Done => (
            (
                "Claude に送りました",
                th.ink_soft,
                kit::eased(since, kit::MARK_MS / 2, SHOW_MS),
            ),
            Some((kit::Mark::Check, kit::landed(since))),
        ),
        ShellPartStateV1::Failed => (
            (
                "100 字までです。分けて送ってください",
                th.attention,
                kit::eased(since, 0, SHOW_MS),
            ),
            None,
        ),
        ShellPartStateV1::Disabled => (
            ("Claude Code にログインしていません", th.ink_faint, 1.0),
            None,
        ),
        ShellPartStateV1::Running => (("かなで入力中", th.ink_faint, 1.0), None),
        _ => (("", th.ink_faint, 1.0), None),
    };
    draw_area(
        surface,
        b,
        frame,
        &Area {
            text: &text,
            preedit,
            placeholder: PLACEHOLDER,
            caret: match state {
                ShellPartStateV1::Pressed => kit::eased(since, 0, TOUCH_MS),
                ShellPartStateV1::Running | ShellPartStateV1::Failed => 1.0,
                _ => 0.0,
            },
            lines,
            count: (count.as_str(), count.as_str(), None),
            foot,
            mark,
            over: n > LIMIT,
        },
        look.live,
    );
    if state == ShellPartStateV1::Running {
        let _ = field::draw_kana(
            surface,
            b.right() - field::pad(&th),
            b.y + scaled(&th, 6) + line_h(&th) / 2,
            kit::eased(since, 0, TOUCH_MS),
            look.live,
            th.card,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed | ShellPartStateV1::Running => {
            look.within(TOUCH_MS)
        }
        ShellPartStateV1::Done => look.within(MOVE_MS + SHOW_MS * 2),
        ShellPartStateV1::Failed => look.within(SHOW_MS),
        _ => false,
    }
}

// ---- the sample to try: add, clear, send ------------------------------------------------

/// The sample's value: how many sentences are written (three bits), the box
/// has the keyboard, and what the last send came to.
const COUNT: u16 = 7;
const FOCUS: u16 = 8;
const SENT: u16 = 16;
const REFUSED: u16 = 32;

/// How long a change of the sample shows.
const CHANGE_MS: u64 = MOVE_MS + SHOW_MS * 2 + TICKER_MS;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th) + scaled(th, 8),
        box_h(th, LINES as f32) + scaled(th, 8) + scaled(th, 32),
    )
}

fn try_buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 3] {
    let h = scaled(th, 26);
    let y = r.bottom() - h - scaled(th, 2);
    let mut x = r.x + scaled(th, 4);
    core::array::from_fn(|at| {
        let words = ["1 文足す", "消す", "送る"][at];
        let w = widgets::button_width(th, words);
        let b = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
        (b, words)
    })
}

fn box_of(th: &ShellThemeV1, r: ShellRect, lines: f32) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 4),
        w: width(th),
        h: box_h(th, lines),
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (now, was) = (look.value, look.was);
    let (n_now, n_was) = (usize::from(now & COUNT), usize::from(was & COUNT));
    let (text, old) = (text_of(n_now), text_of(n_was));
    let room = room_w(&th);
    let (l_now, l_was) = (
        lines_of(&th, &text, "", room) as f32,
        lines_of(&th, &old, "", room) as f32,
    );
    let t = since.map_or(1.0, |s| {
        ease_out(super::super::motion::progress(s, MOVE_MS))
    });
    let lines = l_was + (l_now - l_was) * t;
    let (c_now, c_was) = (text.chars().count(), old.chars().count());
    let (count, count_was) = (count_text(c_now), count_text(c_was));
    let toward = |bit: u16, length: u64| {
        let k = kit::eased(since, 0, length);
        match (was & bit != 0, now & bit != 0) {
            (false, true) => k,
            (true, false) => 1.0 - k,
            (_, on) => f32::from(u8::from(on)),
        }
    };
    let touch = look.touch_of(0);
    let refused = toward(REFUSED, TOUCH_MS);
    let sent_now = now & SENT != 0 && was & SENT == 0;
    let (foot, mark) = if now & SENT != 0 {
        (
            (
                "Claude に送りました",
                th.ink_soft,
                if sent_now {
                    kit::eased(since, kit::MARK_MS / 2, SHOW_MS)
                } else {
                    1.0
                },
            ),
            Some((kit::Mark::Check, kit::landed(since.filter(|_| sent_now)))),
        )
    } else if now & REFUSED != 0 {
        let why = if n_now == 0 {
            "何も書いていないので送れません"
        } else {
            "100 字までです。分けて送ってください"
        };
        ((why, th.attention, refused), None)
    } else if c_now > LIMIT {
        (("100 字を超えています", th.attention, 1.0), None)
    } else {
        (("", th.ink_faint, 1.0), None)
    };
    draw_area(
        surface,
        box_of(&th, r, lines),
        Frame {
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            focus: toward(FOCUS, TOUCH_MS),
            tone: if refused > 0.0 {
                Tone::Wrong(refused)
            } else if sent_now {
                Tone::Good(1.0 - kit::eased(since, MOVE_MS + SHOW_MS, SHOW_MS))
            } else {
                Tone::Plain
            },
            dim: false,
        },
        &Area {
            text: &text,
            preedit: "",
            placeholder: PLACEHOLDER,
            caret: toward(FOCUS, TOUCH_MS),
            lines,
            count: (
                count.as_str(),
                count_was.as_str(),
                since.filter(|_| c_now != c_was),
            ),
            foot,
            mark,
            over: c_now > LIMIT,
        },
        look.live,
    );
    for (at, (b, words)) in try_buttons(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8 + 1);
        let usable = match at {
            0 => n_now < SENTENCES.len(),
            1 => n_now > 0,
            _ => true,
        };
        if usable {
            widgets::button(
                surface,
                *b,
                words,
                if at == 2 {
                    ButtonLevel::Primary
                } else {
                    ButtonLevel::Normal
                },
                widgets::touch_amount(touch, None, false),
                touch == Touch::Pressed,
            );
        } else {
            kit::disabled_button(surface, *b, words);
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

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let n = usize::from(look.value & COUNT);
        let room = room_w(th);
        let lines = lines_of(th, &text_of(n), "", room) as f32;
        out.push(box_of(th, r, lines));
        for (b, _) in try_buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let n = v & COUNT;
    let next = match control {
        0 => (v ^ FOCUS) & !(SENT | REFUSED),
        1 if usize::from(n) < SENTENCES.len() => {
            ((v & !COUNT) | (n + 1) | FOCUS) & !(SENT | REFUSED)
        }
        2 if n > 0 => ((v & !COUNT) | FOCUS) & !(SENT | REFUSED),
        // Sent: the box is empty again for the next. Too long or empty, it
        // is not sent.
        3 if text_of(usize::from(n)).chars().count() > LIMIT || n == 0 => {
            (v | REFUSED | FOCUS) & !SENT
        }
        3 => ((v & !COUNT) | SENT) & !(REFUSED | FOCUS),
        _ => return None,
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "text-area",
    group: ShellPartGroupV1::Base,
    name: "複数行の入力",
    role: "エージェントへの頼みごと、メモ",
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
    controls,
    press,
    ..PartV1::BASE
};

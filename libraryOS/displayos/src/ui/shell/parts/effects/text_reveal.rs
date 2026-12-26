//! text-reveal（届いた文字の現れ）: the words of a reply as they arrive,
//! each character rising a little into place as it comes, with the caret
//! after the last. It shows what has arrived and nothing else: no word
//! that is already there is held back to be shown later. The sample's
//! words arrive at a pace of their own (sample data); in Dawn the pace is
//! the stream's.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

const REPLY: &str = "accept4 が毎秒 約 5,000 回呼ばれています。戻り値はすべて EAGAIN です。";
const WAITING: &str = "返事を待っています（見本）";
const AGAIN: &str = "もう一度受け取る";
/// How far apart the sample's characters arrive.
const ARRIVE_MS: u64 = 40;
/// How long a character takes to come into place.
const LAND_MS: u64 = SHOW_MS / 2;
const PX: u16 = 13;

/// When the last character of the reply is in place.
fn arrived_ms() -> u64 {
    REPLY.chars().count() as u64 * ARRIVE_MS + LAND_MS
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 72))
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 104))
}

fn again_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, AGAIN);
    let h = scaled(th, 26);
    ShellRect {
        x: r.right() - w,
        y: r.bottom() - h,
        w,
        h,
    }
}

/// The reply in `r`, the characters arrived `since_ms` into its arrival
/// (`None`: all of it, at rest), with the caret `caret` strong.
fn draw_reply(
    surface: &mut Surface<'_>,
    r: ShellRect,
    since_ms: Option<u64>,
    caret: f32,
    ground: [u8; 3],
) {
    let th = surface.th;
    let style = th.text(PX, th.ink);
    let lh = kit::line_h(style) + scaled(&th, 3);
    let mut lines = [""; 3];
    let n = kit::wrap(REPLY, style, r.w, &mut lines);
    let rise = RISE_PX * 0.4 * th.font_scale as f32 / 100.0;
    let mut k = 0u64;
    let mut end = (r.x, r.y);
    for (row, line) in lines[..n].iter().enumerate() {
        let y = r.y + row as i32 * lh;
        let mut x = r.x;
        for (at, ch) in line.char_indices() {
            let t = match since_ms {
                None => 1.0,
                Some(since) => match since.checked_sub(k * ARRIVE_MS) {
                    Some(into) => ease_out((into as f32 / LAND_MS as f32).min(1.0)),
                    None => 0.0,
                },
            };
            k += 1;
            let glyph = &line[at..at + ch.len_utf8()];
            let w = paint::measure(glyph, style);
            if t <= 0.0 {
                break;
            }
            let dy = libm::roundf((1.0 - t) * rise) as i32;
            let _ = kit::text_in(
                surface,
                r,
                x,
                y + dy,
                th.text(PX, kit::faded(ground, th.ink, t)),
                glyph,
            );
            x += w;
            end = (x, y);
        }
    }
    if caret > 0.0 {
        let bar = ShellRect {
            x: end.0 + 1,
            y: end.1 + 1,
            w: 1,
            h: kit::line_h(style) - 2,
        };
        paint::blend_rect(
            surface,
            kit::intersect(bar, r),
            th.ink_soft,
            (255.0 * caret) as u8,
        );
    }
}

fn draw_words(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    match look.state {
        ShellPartStateV1::Running => {
            let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
            draw_reply(surface, r, since, 1.0, look.ground);
        }
        ShellPartStateV1::Done => {
            // All there; the caret goes.
            draw_reply(surface, r, None, 1.0 - look.out(0, MOVE_MS), look.ground);
        }
        _ => {
            let _ = kit::text_in(surface, r, r.x, r.y, th.text(PX, th.ink_faint), WAITING);
        }
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        if look.trying {
            let b = again_rect(&th, r);
            draw_words(
                surface,
                ShellRect {
                    h: b.y - r.y - scaled(&th, 6),
                    ..r
                },
                look,
            );
            let touch = look.touch_of(0);
            if look.state == ShellPartStateV1::Running {
                kit::disabled_button(surface, b, AGAIN);
            } else {
                widgets::button(
                    surface,
                    b,
                    AGAIN,
                    ButtonLevel::Normal,
                    widgets::touch_amount(touch, None, false),
                    touch == Touch::Pressed,
                );
            }
        } else {
            draw_words(surface, r, look);
        }
    });
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && look.within(arrived_ms()),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

/// The sample as it stands: the reply ends by itself once all of it is
/// there, a change at a time of its own (the view looks ahead for it).
fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    let end = arrived_ms();
    if tried.state == ShellPartStateV1::Running
        && look.since_ms != super::super::REST
        && look.since_ms >= end
    {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        look.since_ms -= end;
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && look.state != ShellPartStateV1::Running {
        out.push(again_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let running = tried.state == ShellPartStateV1::Running
        && now_ms.saturating_sub(tried.at_ms) < arrived_ms();
    (control == 0 && !running).then(|| tried.going(ShellPartStateV1::Running, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "text-reveal",
    group: ShellPartGroupV1::Effects,
    name: "届いた文字の現れ",
    role: "返事の文字が届いた順に、少し上がって現れる。後ろにカーソルが付き、届き終わると消える。届いた文字だけを見せ、届いている文字を隠して後から見せることはしない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 2_600,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

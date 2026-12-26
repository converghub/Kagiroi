//! text-field（一行の入力）: a box of one line of text, as the settings'
//! fields and the palette's search. The pointer brightens its outline; the
//! keyboard's focus turns it the accent with a soft ring that grows out of
//! it, and the caret stands where typing goes. What is composed in Japanese
//! stands at the caret underlined in the accent, with the input's tag at
//! the right end. A value that is taken draws its check; one that is not
//! turns the outline to attention and marks the character that is wrong.
//!
//! The part draws text it is given; it does not edit. The text, the caret,
//! the selection and what is composed come from the text's owner (the
//! field's drawing is the foundation's, `field`). In the parts view the
//! owner is the view: the sample to try takes what is typed into its
//! field, Backspace, Japanese and a paste, by the shell's rule of a line
//! (`settings::shell_text_edited`).

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
// The field's drawing and the helpers below moved to the foundation
// (`field`, `kit`, `PartLook::value_since`). They keep their names here too,
// for the groups that started from the base group's head (`99a5e08`) and
// use them as `text_field::...`.
#[allow(unused_imports)]
pub(in super::super) use super::super::field::{
    Edit, Frame, PX, Tone, draw_edit, draw_frame, draw_kana, draw_placeholder, draw_result, height,
    pad,
};
#[allow(unused_imports)]
pub(in super::super) use super::super::kit::{eased, landed};

/// When the sample's value last changed (`PartLook::value_since`).
#[allow(dead_code)]
pub(in super::super) fn value_since(look: &PartLook) -> Option<u64> {
    look.value_since()
}
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

extern crate alloc;

// ---- the sample: the prompt's name ---------------------------------------------------

const NAME: &str = "kagi-sh";
/// A name that is not taken: a slash cannot stand in it.
const WRONG: &str = "kagi/sh";
const COMPOSED: &str = "さぎょう";
const PLACEHOLDER: &str = "名前（例: kagi-sh）";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 260), scaled(th, 40))
}

fn field_rect(th: &ShellThemeV1, r: ShellRect, w: i32) -> ShellRect {
    let h = height(th);
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + (r.h - h) / 2,
        w,
        h,
    }
}

/// Where the words of a field go, inside its padding, `end` pixels kept at
/// its right end.
fn words_clip(th: &ShellThemeV1, field: ShellRect, end: i32) -> ShellRect {
    let pad = pad(th);
    ShellRect {
        x: field.x + pad,
        y: field.y + 1,
        w: (field.w - pad * 2 - end).max(0),
        h: field.h - 2,
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let field = field_rect(&th, r, r.w - scaled(&th, 8));
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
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
        // Taken: the outline says so a moment and goes back to rest.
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
    draw_frame(surface, field, frame, look.live);
    let cy = field.y + field.h / 2;
    let right = field.right() - pad(&th);
    let mut end = 0;
    match state {
        ShellPartStateV1::Running => {
            end = draw_kana(
                surface,
                right,
                cy,
                kit::eased(since, 0, TOUCH_MS),
                look.live,
                th.card,
            );
        }
        ShellPartStateV1::Done => {
            end = draw_result(surface, right, cy, kit::Mark::Check, kit::landed(since));
        }
        ShellPartStateV1::Failed => {
            end = draw_result(surface, right, cy, kit::Mark::Cross, kit::landed(since));
        }
        _ => {}
    }
    let clip = words_clip(&th, field, end);
    let (text, ink) = match state {
        ShellPartStateV1::Failed => (WRONG, th.ink),
        ShellPartStateV1::Disabled => (NAME, th.ink_dim),
        _ => (NAME, th.ink),
    };
    let edit = Edit {
        preedit: if state == ShellPartStateV1::Running {
            COMPOSED
        } else {
            ""
        },
        kana: state == ShellPartStateV1::Running,
        ..Edit::plain(text)
    };
    let caret = match state {
        ShellPartStateV1::Pressed => kit::eased(since, 0, TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Failed => 1.0,
        _ => 0.0,
    };
    let _ = draw_edit(surface, clip, cy, &edit, caret, ink, look.live);
    if state == ShellPartStateV1::Failed {
        underline_wrong(surface, clip, clip.x, cy, WRONG, ink);
    }
}

/// The character of `text`, written from `x` on, that is not taken,
/// underlined.
fn underline_wrong(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    text: &str,
    ink: paint::Rgb,
) {
    let th = surface.th;
    let Some(at) = text.find('/') else {
        return;
    };
    let style = th.text(PX, ink);
    let x0 = x + paint::measure(&text[..at], style);
    let w = paint::measure("/", style);
    let lh = kit::line_h(style);
    paint::fill_rect(
        surface,
        kit::intersect(
            ShellRect {
                x: x0,
                y: cy + lh / 2,
                w,
                h: scaled(&th, 2),
            },
            clip,
        ),
        th.attention,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed | ShellPartStateV1::Running => {
            look.within(TOUCH_MS)
        }
        ShellPartStateV1::Done => look.within((MOVE_MS + SHOW_MS * 2).max(kit::MARK_MS)),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

// ---- the sample to try: type, clear, put back and save -------------------------------

/// The sample's value: the field has the keyboard, the text was cleared,
/// what the last save came to, and that the text is the one typed
/// (`PartLook::text`) and no longer the name it starts with.
const FOCUS: u16 = 1;
const CLEARED: u16 = 2;
const SAVED: u16 = 4;
const REFUSED: u16 = 8;
const TYPED: u16 = 16;
const RESULT: u16 = SAVED | REFUSED;

/// How long a change of the sample shows.
const CHANGE_MS: u64 = MOVE_MS + SHOW_MS * 2;

/// The text of the sample: what was typed, or the name it starts with.
fn text_of<'a>(value: u16, typed: &'a str) -> &'a str {
    if value & TYPED != 0 { typed } else { NAME }
}

/// A name that is not taken: an empty one, or one with a slash.
fn refused(text: &str) -> bool {
    text.trim().is_empty() || text.contains('/')
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 330), scaled(th, 40))
}

/// The field, the button inside its right end (clear, or put back while
/// the field is empty), and the button that saves.
fn try_rects(th: &ShellThemeV1, r: ShellRect, empty: bool) -> (ShellRect, ShellRect, ShellRect) {
    let save_w = widgets::button_width(th, "保存");
    let gap = scaled(th, 8);
    let field = field_rect(th, r, r.w - scaled(th, 8) - save_w - gap);
    let save = ShellRect {
        x: field.right() + gap,
        y: field.y,
        w: save_w,
        h: field.h,
    };
    let inner_w = if empty {
        widgets::button_width(th, "戻す") - scaled(th, 8)
    } else {
        scaled(th, 22)
    };
    let inner = ShellRect {
        x: field.right() - scaled(th, 4) - inner_w,
        y: field.y + scaled(th, 4),
        w: inner_w,
        h: field.h - scaled(th, 8),
    };
    (field, inner, save)
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let text = text_of(look.value, look.text.as_str());
    let (field, inner, save) = try_rects(&th, r, text.is_empty());
    let since = look.value_since();
    let (now, was) = (look.value, look.was);
    let toward = |bit: u16, delay: u64, length: u64| {
        let t = kit::eased(since, delay, length);
        match (was & bit != 0, now & bit != 0) {
            (false, true) => t,
            (true, false) => 1.0 - t,
            (_, on) => f32::from(u8::from(on)),
        }
    };
    let touch = look.touch_of(0);
    let refused_by = toward(REFUSED, 0, TOUCH_MS);
    // The field shows the keyboard while it has it: in the parts view, while
    // the view types into it.
    let keyboard = look.focus.is_none() || look.typing;
    let focus = if keyboard {
        toward(FOCUS, 0, TOUCH_MS)
    } else {
        0.0
    };
    draw_frame(
        surface,
        field,
        Frame {
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            focus,
            tone: if refused_by > 0.0 {
                Tone::Wrong(refused_by)
            } else {
                Tone::Good(if now & SAVED != 0 && was & SAVED == 0 {
                    1.0 - kit::eased(since, MOVE_MS + SHOW_MS, SHOW_MS)
                } else {
                    0.0
                })
            },
            dim: false,
        },
        look.live,
    );
    let cy = field.y + field.h / 2;
    // The button inside the field's right end.
    let inner_touch = look.touch_of(1);
    if text.is_empty() {
        widgets::button(
            surface,
            inner,
            "戻す",
            ButtonLevel::Quiet,
            widgets::touch_amount(inner_touch, None, false),
            inner_touch == Touch::Pressed,
        );
    } else {
        let lit = widgets::touch_amount(inner_touch, None, false);
        if lit > 0.0 {
            paint::fill_round_rect(surface, inner, inner.h / 2, th.line, inner_touch.wash());
        }
        let (cx, cyy) = (
            (inner.x + inner.w / 2) as f32,
            (inner.y + inner.h / 2) as f32,
        );
        let arm = scaled(&th, 4) as f32;
        let ink = paint::mix(th.ink_faint, th.ink, lit);
        for (a, b) in [((-arm, -arm), (arm, arm)), ((arm, -arm), (-arm, arm))] {
            paint::line(
                surface,
                (cx + a.0, cyy + a.1),
                (cx + b.0, cyy + b.1),
                1.4,
                ink,
                255,
            );
        }
    }
    let mut end = inner.w + scaled(&th, 4);
    let result_since = since.filter(|_| now & RESULT != was & RESULT);
    let mark = if now & SAVED != 0 {
        Some(kit::Mark::Check)
    } else if now & REFUSED != 0 {
        Some(kit::Mark::Cross)
    } else {
        None
    };
    if let Some(mark) = mark {
        end += draw_result(
            surface,
            inner.x - scaled(&th, 4),
            cy,
            mark,
            kit::landed(result_since),
        );
    }
    let edit = if now & TYPED != 0 {
        Edit::of_look(look)
    } else {
        Edit::plain(NAME)
    };
    // While Japanese is composed, the input's tag stands at the right end.
    if keyboard && edit.kana {
        end += draw_kana(
            surface,
            field.right() - pad(&th) - end,
            cy,
            1.0,
            look.live,
            th.card,
        );
    }
    let clip = words_clip(&th, field, end);
    // The text, or what shows while it is empty; the one gives way to the
    // other when it is cleared or put back.
    let cleared = now & CLEARED != 0 && was & CLEARED == 0;
    let put_back = now & CLEARED == 0 && was & CLEARED != 0;
    let gone = if cleared {
        toward(CLEARED, 0, MOVE_MS)
    } else {
        1.0
    };
    if text.is_empty() && edit.preedit.is_empty() {
        // The name the sample started with fades as it is cleared.
        if cleared && was & TYPED == 0 && gone < 1.0 {
            let style = th.text(PX, kit::faded(th.card, th.ink, 1.0 - gone));
            let _ = kit::text_in(surface, clip, clip.x, th.text_top(cy, PX), style, NAME);
        }
        draw_placeholder(surface, clip, cy, PLACEHOLDER, gone, th.card);
        if focus > 0.0 {
            let lh = kit::line_h(th.text(PX, th.ink));
            paint::blend_rect(
                surface,
                kit::intersect(
                    ShellRect {
                        x: clip.x,
                        y: cy - lh / 2,
                        w: 1,
                        h: lh,
                    },
                    clip,
                ),
                look.live,
                (255.0 * focus) as u8,
            );
        }
    } else {
        let shown = if put_back {
            1.0 - toward(CLEARED, 0, MOVE_MS)
        } else {
            1.0
        };
        let ink = kit::faded(th.card, th.ink, shown);
        let caret_x = draw_edit(surface, clip, cy, &edit, focus, ink, look.live);
        if now & REFUSED != 0 {
            // Where the words start: the text moves left to keep the caret
            // in view.
            let before: alloc::string::String = edit.text.chars().take(edit.caret).collect();
            let x = caret_x
                - paint::measure(&before, th.text(PX, ink))
                - paint::measure(edit.preedit, th.text(PX, look.live));
            underline_wrong(surface, clip, x, cy, text, ink);
        }
    }
    let save_touch = look.touch_of(2);
    widgets::button(
        surface,
        save,
        "保存",
        ButtonLevel::Normal,
        widgets::touch_amount(save_touch, None, false),
        save_touch == Touch::Pressed,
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

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let empty = text_of(look.value, look.text.as_str()).is_empty();
        let (field, inner, save) = try_rects(th, r, empty);
        // The field takes what is typed.
        out.push_text(ShellRect {
            w: inner.x - field.x - scaled(th, 2),
            ..field
        });
        out.push(inner);
        out.push(save);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    // The first press makes the name the text typed into.
    let mut next = if v & TYPED == 0 {
        tried.with_text(NAME)
    } else {
        *tried
    };
    let empty = next.text.as_str().is_empty();
    let value = match control {
        // The field takes the keyboard.
        0 => (v | FOCUS | TYPED) & !RESULT,
        // Put back the name while the field is empty, else clear it.
        1 if empty => {
            next = next.with_text(NAME);
            (v | FOCUS | TYPED) & !(RESULT | CLEARED)
        }
        1 => {
            next = next.with_text("");
            (v | FOCUS | TYPED | CLEARED) & !RESULT
        }
        // Save: an empty name, or one with a slash, is not taken.
        2 if refused(next.text.as_str()) => (v | REFUSED | FOCUS | TYPED) & !SAVED,
        2 => (v | SAVED | TYPED) & !(REFUSED | FOCUS),
        _ => return None,
    };
    Some(next.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "text-field",
    group: ShellPartGroupV1::Base,
    name: "一行の入力",
    role: "設定の値、パレットの検索。日本語入力を通す",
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
